// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Web capture: fetch a page, keep its article, convert it to Markdown
//! (`docs/design/0.9.md` §B.3).
//!
//! 1. GET over http or https only: at most 10 MB, 20 s and 5 redirects.
//!    Private, loopback and link-local addresses are refused unless
//!    [`FetchOptions::allow_private`] is set, at every redirect and when
//!    connecting (so a name can't switch to a private address in between).
//!    MCP clients can trigger captures, so this is SSRF defence.
//!    A proxy from the environment (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`,
//!    honouring `NO_PROXY`) is used for public addresses; the proxy itself
//!    may be on loopback. Through a proxy, Quire still refuses names that
//!    resolve to private addresses here, but the proxy looks the name up
//!    again itself, so a name whose DNS answer changes in between (DNS
//!    rebinding) could reach what the proxy can reach.
//! 2. The charset comes from `Content-Type`, a byte-order mark or `<meta>`.
//! 3. A Readability port (`dom_smoothie`) keeps the article (title, byline,
//!    published time, content), falling back to `<body>`.
//!    A page whose elements nest more than 256 deep skips the Readability
//!    step (its time grows steeply with depth).
//! 4. `htmd` converts it to Markdown; links and images are made absolute,
//!    and a link or image to `javascript:`, `vbscript:` or `data:` (but a
//!    `data:image/…` image) is dropped, keeping its text.
//! 5. Up to 20 images of at most 5 MB each are downloaded (or decoded from
//!    `data:` URIs) and deduplicated by SHA-256. Only PNG, JPEG, GIF and
//!    WebP are kept, and only when they decode; SVG (which can carry
//!    scripts) and anything else stays a link.
//!
//! This module has no vault: the caller writes the note and images (the MCP
//! tool and the CLI go through the agent store as `import:url`).

use std::fmt::Write as _;
use std::io::Read as _;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Limits for one capture.
#[derive(Debug, Clone)]
pub struct FetchOptions {
    /// Allow private, loopback and link-local addresses (off by default).
    pub allow_private: bool,
    pub max_page_bytes: u64,
    pub max_image_bytes: u64,
    pub max_images: usize,
    pub max_redirects: u32,
    /// For the page and for each image.
    pub timeout: Duration,
    /// The proxy to use (`http://host:port`); `None`: from the environment.
    pub proxy: Option<String>,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            allow_private: false,
            max_page_bytes: 10 * 1024 * 1024,
            max_image_bytes: 5 * 1024 * 1024,
            max_images: 20,
            max_redirects: 5,
            timeout: Duration::from_secs(20),
            proxy: None,
        }
    }
}

/// Why a capture failed. [`WebError::code`] is stable for tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebError {
    /// Not an http(s) URL, or one with a user name or password in it.
    BadUrl(String),
    /// The address is private, loopback or link-local.
    Blocked(String),
    TooLarge(u64),
    TooManyRedirects,
    /// HTTP status other than 2xx.
    Status(u16),
    /// Not HTML or text.
    NotAPage(String),
    Network(String),
}

impl std::fmt::Display for WebError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadUrl(u) => write!(f, "{u} isn't an http or https address Quire can capture"),
            Self::Blocked(h) => write!(f, "{h} is a private or local address; Quire only fetches public web pages"),
            Self::TooLarge(n) => write!(f, "the page is larger than {} MB", n / (1024 * 1024)),
            Self::TooManyRedirects => f.write_str("the page redirects too many times"),
            Self::Status(s) => write!(f, "the server answered HTTP {s}"),
            Self::NotAPage(t) => write!(f, "the address is {t}, not a web page"),
            Self::Network(m) => write!(f, "couldn't fetch the page: {m}"),
        }
    }
}

impl std::error::Error for WebError {}

impl WebError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::BadUrl(_) => "invalid_args",
            Self::Blocked(_) => "blocked_address",
            Self::TooLarge(_) => "too_large",
            Self::TooManyRedirects => "too_many_redirects",
            Self::Status(_) => "http_error",
            Self::NotAPage(_) => "not_a_page",
            Self::Network(_) => "network",
        }
    }
}

// ------------------------------------------------------------------ URLs

/// The parts of an absolute http(s) URL that matter here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpUrl {
    pub https: bool,
    /// Lowercase; IPv6 without brackets.
    pub host: String,
    pub port: u16,
    /// Path, query and fragment (`/a/b?c#d`), at least `/`.
    pub rest: String,
}

impl HttpUrl {
    pub fn parse(s: &str) -> Result<Self, WebError> {
        let bad = || WebError::BadUrl(s.to_string());
        let t = s.trim();
        let (https, after) = if let Some(r) = strip_prefix_ci(t, "https://") {
            (true, r)
        } else if let Some(r) = strip_prefix_ci(t, "http://") {
            (false, r)
        } else {
            return Err(bad());
        };
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (authority, rest) = after.split_at(end);
        if authority.is_empty() || authority.contains('@') || t.chars().any(|c| c.is_control() || c == ' ') {
            return Err(bad());
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, tail) = v6.split_once(']').ok_or_else(bad)?;
            (h.to_string(), tail.strip_prefix(':').map(str::to_string))
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p.to_string())),
                None => (authority.to_string(), None),
            }
        };
        let port = match port {
            Some(p) => p.parse::<u16>().map_err(|_| bad())?,
            None if https => 443,
            None => 80,
        };
        if host.is_empty() {
            return Err(bad());
        }
        let rest = if rest.is_empty() {
            "/".to_string()
        } else if rest.starts_with('/') {
            rest.to_string()
        } else {
            format!("/{rest}")
        };
        Ok(Self { https, host: host.to_lowercase(), port, rest })
    }

    pub fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        let default = if self.https { 443 } else { 80 };
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == default { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{}", self.port) }
    }

    pub fn as_string(&self) -> String {
        format!("{}{}", self.origin(), self.rest)
    }

    /// The site name for a file name: the host without `www.`.
    pub fn site(&self) -> String {
        self.host.trim_start_matches("www.").to_string()
    }

    /// Resolve `href` against this URL (RFC 3986, enough for links in pages).
    pub fn join(&self, href: &str) -> String {
        let h = href.trim();
        if h.is_empty() {
            return self.as_string();
        }
        if let Some(scheme_end) = h.find(':')
            && h[..scheme_end].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && h[..scheme_end].chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        {
            return h.to_string();
        }
        if let Some(r) = h.strip_prefix("//") {
            return format!("{}://{r}", if self.https { "https" } else { "http" });
        }
        let path_end = self.rest.find(['?', '#']).unwrap_or(self.rest.len());
        let path = &self.rest[..path_end];
        if h.starts_with('#') {
            let no_frag = self.rest.split('#').next().unwrap_or("/");
            return format!("{}{no_frag}{h}", self.origin());
        }
        if h.starts_with('?') {
            return format!("{}{path}{h}", self.origin());
        }
        let (href_path, tail) = h.find(['?', '#']).map_or((h, ""), |i| h.split_at(i));
        let joined = if href_path.starts_with('/') {
            href_path.to_string()
        } else {
            format!("{}{href_path}", &path[..=path.rfind('/').unwrap_or(0)])
        };
        let mut out: Vec<&str> = Vec::new();
        let segs: Vec<&str> = joined.split('/').collect();
        for (i, seg) in segs.iter().enumerate() {
            match *seg {
                "." => {
                    if i == segs.len() - 1 {
                        out.push("");
                    }
                }
                ".." => {
                    if out.len() > 1 {
                        out.pop();
                    }
                    if i == segs.len() - 1 {
                        out.push("");
                    }
                }
                s => out.push(s),
            }
        }
        let mut p = out.join("/");
        if !p.starts_with('/') {
            p.insert(0, '/');
        }
        format!("{}{p}{tail}", self.origin())
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix))
        .then(|| &s[prefix.len()..])
}

// ------------------------------------------------------------- addresses

/// Addresses a capture may not reach: loopback, private, link-local,
/// shared (CGNAT), unspecified, multicast, broadcast and reserved ranges,
/// and IPv6 forms of them.
pub fn is_forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] & 0xffc0) == 0xfec0
                // IPv4-compatible (::a.b.c.d), NAT64 (64:ff9b::/96) and 6to4 (2002::/16) embed IPv4 addresses.
                || (seg[..6] == [0; 6])
                || (seg[0] == 0x64 && seg[1] == 0xff9b)
                || seg[0] == 0x2002
                || (seg[0] == 0x2001 && seg[1] == 0x0db8)
        }
    }
}

/// Resolve `host:port` and check every address.
fn check_host(host: &str, port: u16, allow_private: bool) -> Result<Vec<SocketAddr>, WebError> {
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(|e| WebError::Network(format!("{host}: {e}")))?.collect();
    if addrs.is_empty() {
        return Err(WebError::Network(format!("{host} has no address")));
    }
    if !allow_private && addrs.iter().any(|a| is_forbidden(a.ip())) {
        return Err(WebError::Blocked(host.to_string()));
    }
    Ok(addrs)
}

/// A resolver that refuses forbidden addresses when connecting, so DNS
/// can't hand out a private address after the check. The configured proxy
/// (often on loopback) is the one address it lets through.
#[derive(Debug)]
struct GuardResolver {
    allow_private: bool,
    /// The proxy's host (lowercase, no brackets) and port.
    proxy: Option<(String, u16)>,
}

fn bare_host(h: &str) -> String {
    h.trim_start_matches('[').trim_end_matches(']').to_lowercase()
}

impl ureq::unversioned::resolver::Resolver for GuardResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = ureq::unversioned::resolver::DefaultResolver::default().resolve(uri, config, timeout)?;
        let default_port = if uri.scheme_str() == Some("https") { 443 } else { 80 };
        let port = uri.port_u16().unwrap_or(default_port);
        let is_proxy = self.proxy.as_ref().is_some_and(|(h, p)| uri.host().is_some_and(|u| bare_host(u) == *h) && port == *p);
        if !self.allow_private && !is_proxy && addrs.iter().any(|a| is_forbidden(a.ip())) {
            return Err(ureq::Error::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "blocked private address")));
        }
        Ok(addrs)
    }
}

// ----------------------------------------------------------------- fetch

/// A fetched resource.
#[derive(Debug, Clone)]
pub struct Fetched {
    /// After redirects.
    pub url: HttpUrl,
    pub content_type: String,
    /// The `Cache-Control` header, for callers that cache.
    pub cache_control: String,
    pub bytes: Vec<u8>,
}

fn agent(opts: &FetchOptions, direct: bool, timeout: Duration) -> ureq::Agent {
    // A proxy connects for us, past the connect-time check (see the module
    // docs); the pre-check in `fetch` still applies, and local addresses
    // (allowed with `allow_private`) never use one.
    let proxy = if direct { None } else { opts.proxy.as_deref().map_or_else(ureq::Proxy::try_from_env, |p| ureq::Proxy::new(p).ok()) };
    let exempt = proxy.as_ref().map(|p| (bare_host(p.host()), p.port()));
    // Redirects are followed by `fetch`, which checks each address first.
    let config = quire_base::net::config("capture", quire_base::net::Timeouts::total(timeout), quire_base::net::Redirects::Refuse)
        .proxy(proxy)
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        GuardResolver { allow_private: opts.allow_private, proxy: exempt },
    )
}

/// GET `url` following up to `max_redirects` redirects, each checked.
pub fn fetch(url: &str, opts: &FetchOptions, limit: u64) -> Result<Fetched, WebError> {
    let started = Instant::now();
    let mut current = HttpUrl::parse(url)?;
    for _ in 0..=opts.max_redirects {
        let addrs = check_host(&current.host, current.port, opts.allow_private)?;
        let local = addrs.iter().any(|a| is_forbidden(a.ip()));
        let left = opts.timeout.checked_sub(started.elapsed()).ok_or_else(|| WebError::Network("timed out".into()))?;
        let mut res = agent(opts, local, left).get(current.as_string()).call().map_err(|e| match e {
            ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => WebError::Blocked(current.host.clone()),
            other => WebError::Network(other.to_string()),
        })?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) && status != 304 {
            let loc = res.headers().get("location").and_then(|v| v.to_str().ok()).ok_or(WebError::Status(status))?;
            current = HttpUrl::parse(&current.join(loc))?;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(WebError::Status(status));
        }
        if let Some(len) = res.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok())
            && len > limit
        {
            return Err(WebError::TooLarge(limit));
        }
        let header = |n: &str| res.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let (content_type, cache_control) = (header("content-type"), header("cache-control"));
        let mut bytes = Vec::new();
        res.body_mut().as_reader().take(limit + 1).read_to_end(&mut bytes).map_err(|e| WebError::Network(e.to_string()))?;
        if bytes.len() as u64 > limit {
            return Err(WebError::TooLarge(limit));
        }
        return Ok(Fetched { url: current, content_type, cache_control, bytes });
    }
    Err(WebError::TooManyRedirects)
}

// ---------------------------------------------------------------- decode

/// Decode a page with the charset from `Content-Type`, a BOM or `<meta>`.
pub fn decode(bytes: &[u8], content_type: &str) -> String {
    let from_header = charset_param(content_type);
    let enc = from_header
        .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
        .or_else(|| encoding_rs::Encoding::for_bom(bytes).map(|(e, _)| e))
        .or_else(|| meta_charset(bytes).and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())))
        .unwrap_or(encoding_rs::UTF_8);
    enc.decode(bytes).0.into_owned()
}

fn charset_param(ct: &str) -> Option<String> {
    ct.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim().eq_ignore_ascii_case("charset").then(|| v.trim().trim_matches(['"', '\'']).to_string())
    })
}

/// `<meta charset=…>` or `<meta http-equiv="content-type" content="…; charset=…">`
/// in the first 4 KB.
fn meta_charset(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_lowercase();
    let i = head.find("charset=")?;
    let rest = head[i + 8..].trim_start_matches(['"', '\'']);
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].to_string())
}

// --------------------------------------------------------------- extract

/// What a page says, as Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Article {
    pub title: String,
    pub byline: Option<String>,
    pub published: Option<String>,
    pub site_name: Option<String>,
    /// Markdown; links and image sources absolute.
    pub markdown: String,
    /// The extractor found no article and kept the whole body.
    pub whole_page: bool,
}

/// Elements whose content never reaches the note.
const SKIP_TAGS: [&str; 13] =
    ["script", "style", "noscript", "iframe", "object", "embed", "form", "button", "input", "select", "textarea", "svg", "template"];

fn converter() -> htmd::HtmlToMarkdown {
    htmd::HtmlToMarkdown::builder()
        .options(htmd::options::Options {
            bullet_list_marker: htmd::options::BulletListMarker::Dash,
            ul_bullet_spacing: 1,
            ol_number_spacing: 1,
            hr_style: htmd::options::HrStyle::Dashes,
            ..htmd::options::Options::default()
        })
        .skip_tags(SKIP_TAGS.to_vec())
        .build()
}

/// Element nesting beyond which a page is kept as plain text. The HTML to
/// Markdown converter recurses once per level, so a hostile page nested
/// thousands deep would overflow the stack and abort the process: htmd 0.6
/// manages about 500 nested lists or 1,200 nested `div`s on a 2 MiB stack,
/// and Windows gives a main thread 1 MiB. Real pages stay far below this.
const MAX_NESTING: usize = 256;

/// `html` as Markdown, or as escaped plain text when it nests too deeply.
fn to_markdown(html: &str) -> String {
    let conv = converter();
    let Ok(tree) = conv.html_to_tree(html) else { return String::new() };
    if nesting(&tree) <= MAX_NESTING { conv.convert(&tree).unwrap_or_default() } else { plain_text(&tree) }
}

/// The deepest element nesting of `tree` (without recursion).
fn nesting(tree: &htmd::node::Tree) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(tree.root(), 0usize)];
    while let Some((node, depth)) = stack.pop() {
        deepest = deepest.max(depth);
        let next = depth + usize::from(node.node_type() == htmd::node::NodeType::Element);
        let mut child = node.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push((c, next));
        }
    }
    deepest
}

/// `node`'s children onto `stack`, so that they pop in document order.
fn push_children<'a>(stack: &mut Vec<htmd::node::Node<'a>>, node: &htmd::node::Node<'a>) {
    let mut child = node.last_child();
    while let Some(c) = child {
        child = c.prev_sibling();
        stack.push(c);
    }
}

/// The text of `tree` (without recursion): no element of [`SKIP_TAGS`], a
/// blank line between blocks, Markdown's characters escaped.
fn plain_text(tree: &htmd::node::Tree) -> String {
    const BLOCKS: [&str; 22] = [
        "address",
        "article",
        "aside",
        "blockquote",
        "br",
        "dd",
        "div",
        "dl",
        "dt",
        "figure",
        "footer",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "li",
        "p",
        "pre",
        "tr",
    ];
    let mut out = String::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.node_type() {
            htmd::node::NodeType::Text => {
                let text = node.text().map(|t| t.to_string()).unwrap_or_default();
                if text.starts_with(char::is_whitespace) && !out.ends_with(char::is_whitespace) {
                    out.push(' ');
                }
                for (i, word) in text.split_whitespace().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    for c in word.chars() {
                        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '~' | '|') {
                            out.push('\\');
                        }
                        out.push(c);
                    }
                }
                if text.ends_with(char::is_whitespace) && !text.trim().is_empty() {
                    out.push(' ');
                }
            }
            htmd::node::NodeType::Element => {
                let tag = node.tag_name().unwrap_or_default();
                if SKIP_TAGS.contains(&tag) {
                    continue;
                }
                if BLOCKS.contains(&tag) {
                    out.push_str("\n\n");
                }
                push_children(&mut stack, &node);
            }
            _ => push_children(&mut stack, &node),
        }
    }
    out
}

/// Whether `html`'s elements nest deeper than `limit`, by a scan of its
/// tags (no tree is built): void elements, `/>`, comments, declarations and
/// the text of `script`, `style`, `textarea` and `title` don't count.
fn nests_deeper_than(html: &str, limit: usize) -> bool {
    const VOID: [&str; 14] =
        ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
    const RAW: [&str; 4] = ["script", "style", "textarea", "title"];
    let lower = html.to_ascii_lowercase();
    let b = lower.as_bytes();
    let (mut depth, mut i) = (0usize, 0usize);
    while let Some(off) = lower[i..].find('<') {
        let at = i + off;
        let rest = &lower[at..];
        if rest.starts_with("<!--") {
            i = rest.find("-->").map_or(b.len(), |e| at + e + 3);
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[1..end];
        i = at + end + 1;
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            if !VOID.contains(&name) {
                depth = depth.saturating_sub(1);
            }
            continue;
        }
        let name: String = tag.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        if name.is_empty() || tag.ends_with('/') || VOID.contains(&name.as_str()) {
            continue;
        }
        if RAW.contains(&name.as_str()) {
            // Its text is not markup: on to its closing tag.
            i = lower[i..].find(&format!("</{name}")).map_or(b.len(), |e| i + e);
            continue;
        }
        depth += 1;
        if depth > limit {
            return true;
        }
    }
    false
}

/// Keep the article of `html` (from `url`) as Markdown.
pub fn extract(html: &str, url: &HttpUrl) -> Article {
    let page_url = url.as_string();
    let parsed = if nests_deeper_than(html, MAX_NESTING) {
        None
    } else {
        dom_smoothie::Readability::new(html, Some(page_url.as_str()), None).and_then(|mut r| r.parse()).ok()
    };
    let (title, byline, published, site_name, content, whole_page) = match parsed {
        Some(a) if a.length > 0 => (a.title, a.byline, a.published_time, a.site_name, a.content.to_string(), false),
        _ => {
            let body = html
                .find("<body")
                .and_then(|i| html[i..].find('>').map(|j| i + j + 1))
                .map_or(html, |start| &html[start..html.rfind("</body>").filter(|&e| e >= start).unwrap_or(html.len())]);
            (title_tag(html).unwrap_or_default(), None, None, None, body.to_string(), true)
        }
    };
    let md = to_markdown(&content);
    let markdown = absolutize(&tidy(&md), url);
    let title = if title.trim().is_empty() { url.site() } else { clean_title(&collapse_ws(&title), site_name.as_deref(), &url.site()) };
    Article { title, byline: byline.map(|b| collapse_ws(&b)), published, site_name, markdown, whole_page }
}

/// "Ropes | Example Blog" → "Ropes" when the other part is the site's name.
fn clean_title(title: &str, site_name: Option<&str>, host: &str) -> String {
    for sep in [" | ", " – ", " — ", " - ", " · ", " :: ", " » "] {
        if let Some((a, b)) = title.rsplit_once(sep) {
            let b = b.trim().to_lowercase();
            let is_site = site_name.is_some_and(|s| s.trim().to_lowercase() == b) || host.to_lowercase().starts_with(&b.replace(' ', ""));
            if is_site && !a.trim().is_empty() {
                return a.trim().to_string();
            }
        }
    }
    title.to_string()
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn title_tag(html: &str) -> Option<String> {
    let lower = html.to_lowercase();
    let start = lower.find("<title")?;
    let open_end = lower[start..].find('>')? + start + 1;
    let close = lower[open_end..].find("</title>")? + open_end;
    Some(collapse_ws(&html[open_end..close]))
}

/// Trailing spaces off, at most one blank line in a row, one final newline.
fn tidy(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut blank = 0;
    let mut in_fence = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        let l = if in_fence { line } else { line.trim_end() };
        if l.trim().is_empty() && !in_fence {
            blank += 1;
            if blank > 1 || out.is_empty() {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(l);
        out.push('\n');
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

/// Whether the byte at `i` is escaped (an odd number of `\` before it).
fn escaped(b: &[u8], i: usize) -> bool {
    b[..i].iter().rev().take_while(|&&c| c == b'\\').count() % 2 == 1
}

/// Longest link text looked back over for its `[`.
const MAX_LINK_TEXT: usize = 4096;

/// Where the link text that ends at the `]` at `close` starts: its `[`
/// (unescaped, brackets inside balanced, on the same line and at most
/// [`MAX_LINK_TEXT`] bytes back), if any.
fn link_open(b: &[u8], close: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut j = close;
    let floor = close.saturating_sub(MAX_LINK_TEXT);
    while j > floor {
        j -= 1;
        match b[j] {
            b'\n' => return None,
            b']' if !escaped(b, j) => depth += 1,
            b'[' if !escaped(b, j) => {
                if depth == 0 {
                    return Some(j);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// Spans of `[text](target)` and `![alt](target)`: (start of `(`+1, end before `)`).
/// An escaped `\]` or `\[` is text, not a link.
fn link_targets(md: &str) -> Vec<(usize, usize, bool)> {
    links(md).into_iter().map(|l| (l.start, l.end, l.image)).collect()
}

/// A link or image in Markdown: `[` (or `!` of `![`) at `open`, the target between `start` and `end`.
struct Link {
    open: usize,
    start: usize,
    end: usize,
    image: bool,
}

fn links(md: &str) -> Vec<Link> {
    let b = md.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b']' && b[i + 1] == b'(' && !escaped(b, i) {
            let found = link_open(b, i);
            let Some(open) = found else {
                i += 1;
                continue;
            };
            let image = open > 0 && b[open - 1] == b'!' && !escaped(b, open - 1);
            let start = i + 2;
            let mut depth = 0;
            let mut j = start;
            while j < b.len() {
                match b[j] {
                    b'(' => depth += 1,
                    b')' if depth == 0 => break,
                    b')' => depth -= 1,
                    b'\n' => break,
                    _ => {}
                }
                j += 1;
            }
            if j < b.len() && b[j] == b')' {
                out.push(Link { open: if image { open - 1 } else { open }, start, end: j, image });
                i = j;
            }
        }
        i += 1;
    }
    out
}

/// The URL part of a link target (`url "title"` or `<url>`).
fn target_url(t: &str) -> &str {
    let t = t.trim();
    if let Some(r) = t.strip_prefix('<') {
        return r.split('>').next().unwrap_or(r);
    }
    t.split_whitespace().next().unwrap_or(t)
}

/// Whether a link or image may point at `url`: not `javascript:`,
/// `vbscript:` or `data:` (but a `data:image/…` image), in any case, and
/// with whitespace or control characters anywhere in it ignored, as
/// browsers ignore them.
fn safe_target(url: &str, image: bool) -> bool {
    // Up to the first `/`, `?` or `#`: where a scheme's `:` would be.
    let head: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .take_while(|c| !matches!(c, '/' | '?' | '#'))
        .collect::<String>()
        .to_ascii_lowercase();
    let Some((scheme, _)) = head.split_once(':') else { return true };
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        // Not a scheme (`a b:c`, `:x`): a relative path.
        return true;
    }
    match scheme {
        "http" | "https" | "mailto" => true,
        "data" => {
            image && {
                let bare: String = url.chars().filter(|c| !c.is_whitespace() && !c.is_control()).take(11).collect();
                bare.eq_ignore_ascii_case("data:image/")
            }
        }
        _ => false,
    }
}

/// Autolinks `<scheme:…>` whose target isn't [`safe_target`]: the byte
/// range of each `<`, to be escaped so the text stays and no link is made.
fn unsafe_autolinks(md: &str) -> Vec<usize> {
    let b = md.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = md[i..].find('<') {
        let at = i + off;
        i = at + 1;
        if escaped(b, at) {
            continue;
        }
        let Some(len) = md[i..].find(['>', '<', ' ', '\n']) else { break };
        if b.get(i + len) == Some(&b'>') && md[i..i + len].contains(':') && !safe_target(&md[i..i + len], false) {
            out.push(at);
        }
    }
    out
}

/// Make every link and image target absolute, and drop each link and
/// image whose target isn't [`safe_target`] (a scheme other than http,
/// https and mailto, or `data:` but for an image), keeping its text; such
/// an autolink `<javascript:…>` becomes text.
fn absolutize(md: &str, base: &HttpUrl) -> String {
    // (from, to, replacement), not overlapping: a link inside another's text
    // (an image in a link) is edited inside it.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for l in links(md) {
        let (s, e) = (l.start, l.end);
        let target = &md[s..e];
        let url = target_url(target);
        if !safe_target(target.trim().trim_start_matches('<'), l.image) {
            // `[text](target)` becomes `text`; an image keeps its alt text.
            edits.push((l.open, l.open + if l.image { 2 } else { 1 }, String::new()));
            edits.push((s - 2, e + 1, String::new()));
            continue;
        }
        if url.starts_with("data:") || url.starts_with('#') {
            continue;
        }
        let abs = base.join(url);
        if abs != url {
            edits.push((s, e, target.replacen(url, &abs, 1)));
        }
    }
    for at in unsafe_autolinks(md) {
        edits.push((at, at, "\\".into()));
    }
    edits.sort_by_key(|x| x.0);
    let mut out = String::with_capacity(md.len());
    let mut last = 0;
    for (from, to, with) in edits {
        if from < last {
            continue;
        }
        out.push_str(&md[last..from]);
        out.push_str(&with);
        last = to;
    }
    out.push_str(&md[last..]);
    out
}

// ---------------------------------------------------------------- images

/// An image the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// As written in the Markdown (absolute URL or `data:` URI).
    pub src: String,
    pub bytes: Vec<u8>,
    /// `png`, `jpg`, `gif` or `webp`.
    pub ext: &'static str,
    /// Hex SHA-256 of the bytes.
    pub sha256: String,
    /// A file name from the URL (without extension), for the attachment.
    pub name: String,
}

/// The type of an image Quire keeps: PNG, JPEG, GIF or WebP by its magic
/// number, and only if it decodes (within 16384 px a side and 128 MB). Any
/// other file, SVG included, is `None`.
pub fn image_ext(bytes: &[u8]) -> Option<&'static str> {
    let starts = |m: &[u8]| bytes.starts_with(m);
    let (ext, format) = if starts(b"\x89PNG\r\n\x1a\n") {
        ("png", image::ImageFormat::Png)
    } else if starts(b"\xff\xd8\xff") {
        ("jpg", image::ImageFormat::Jpeg)
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        ("gif", image::ImageFormat::Gif)
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ("webp", image::ImageFormat::WebP)
    } else {
        return None;
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().is_ok().then_some(ext)
}

/// Whether `bytes` look like an SVG document (kept as a link, never a file).
fn looks_like_svg(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_lowercase().contains("<svg")
}

/// Decode a base64 `data:` image URI.
pub fn decode_data_uri(uri: &str, max: u64) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let rest = uri.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.to_lowercase().starts_with("image/") {
        return None;
    }
    let bytes = if meta.to_lowercase().ends_with(";base64") {
        base64::engine::general_purpose::STANDARD.decode(data.trim().as_bytes()).ok()?
    } else {
        percent_decode(data)
    };
    (bytes.len() as u64 <= max).then_some(bytes)
}

use quire_base::enc::percent_decode_bytes as percent_decode;

fn image_name(src: &str, ext: &str) -> String {
    if src.starts_with("data:") {
        return "image".into();
    }
    let path = src.split(['?', '#']).next().unwrap_or(src);
    let file = path.rsplit('/').next().unwrap_or("image");
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let clean: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).take(60).collect();
    let clean = clean.trim_matches('-').to_string();
    if clean.is_empty() { format!("image-{ext}") } else { clean }
}

// --------------------------------------------------------------- capture

/// A captured page: the article, its images, and what went wrong on the way.
#[derive(Debug, Clone)]
pub struct Captured {
    pub url: HttpUrl,
    pub article: Article,
    /// Unique by content; `Article::markdown` still names them by `src`.
    pub images: Vec<Image>,
    pub warnings: Vec<String>,
}

/// Fetch `url` and everything it shows, within `opts`.
pub fn capture(url: &str, opts: &FetchOptions) -> Result<Captured, WebError> {
    let page = fetch(url, opts, opts.max_page_bytes)?;
    let ct = page.content_type.to_lowercase();
    let mime = ct.split(';').next().unwrap_or_default().trim().to_string();
    let article = match mime.as_str() {
        "" | "text/html" | "application/xhtml+xml" => extract(&decode(&page.bytes, &page.content_type), &page.url),
        "text/plain" | "text/markdown" | "text/x-markdown" => {
            let text = decode(&page.bytes, &page.content_type);
            let title = page.url.rest.rsplit('/').find(|s| !s.is_empty()).map_or_else(|| page.url.site(), str::to_string);
            let markdown = if mime == "text/plain" {
                format!("```text\n{}\n```\n", text.trim_end().replace("```", "ʼʼʼ"))
            } else {
                // Markdown as served: its links pass the same check as a page's.
                absolutize(&text, &page.url)
            };
            Article { title, byline: None, published: None, site_name: None, markdown, whole_page: true }
        }
        other => return Err(WebError::NotAPage(other.to_string())),
    };
    let mut images: Vec<Image> = Vec::new();
    let mut warnings = Vec::new();
    let mut seen_src = std::collections::HashSet::new();
    for (s, e, is_image) in link_targets(&article.markdown) {
        if !is_image {
            continue;
        }
        let src = target_url(&article.markdown[s..e]).to_string();
        if !seen_src.insert(src.clone()) {
            continue;
        }
        if images.len() >= opts.max_images {
            warnings.push(format!("Only the first {} images were saved.", opts.max_images));
            break;
        }
        let bytes = if src.starts_with("data:") {
            let Some(b) = decode_data_uri(&src, opts.max_image_bytes) else {
                warnings.push("An embedded image couldn't be decoded or is too large.".into());
                continue;
            };
            b
        } else {
            match fetch(&src, &FetchOptions { timeout: opts.timeout.min(Duration::from_secs(10)), ..opts.clone() }, opts.max_image_bytes) {
                Ok(f) => f.bytes,
                Err(e) => {
                    warnings.push(format!("Image {src}: {e}."));
                    continue;
                }
            }
        };
        let Some(ext) = image_ext(&bytes) else {
            let what = if src.starts_with("data:") { "An embedded file" } else { src.as_str() };
            warnings.push(if looks_like_svg(&bytes) {
                format!("{what} is an SVG image, left as a link (SVG can contain scripts).")
            } else {
                format!("{what} isn't a PNG, JPEG, GIF or WebP image Quire can read, so it was left as a link.")
            });
            continue;
        };
        let sha256 = quire_base::enc::sha256_hex(&bytes);
        let name = image_name(&src, ext);
        images.push(Image { src, bytes, ext, sha256, name });
    }
    Ok(Captured { url: page.url, article, images, warnings })
}

/// Replace each image `![alt](src)` whose `src` is in `names` by `![[file]]`
/// (keeping the alt text as the embed's display text when there is one).
pub fn embed_images<S: std::hash::BuildHasher>(md: &str, names: &std::collections::HashMap<String, String, S>) -> String {
    let mut out = String::with_capacity(md.len());
    let mut last = 0;
    for (s, e, is_image) in link_targets(md) {
        if !is_image {
            continue;
        }
        let src = target_url(&md[s..e]);
        let Some(file) = names.get(src) else { continue };
        let Some(open) = md[..s].rfind("![") else { continue };
        let alt = md[open + 2..s - 2].trim();
        out.push_str(&md[last..open]);
        if alt.is_empty() || alt.contains(['[', ']', '|']) {
            let _ = write!(out, "![[{file}]]");
        } else {
            let _ = write!(out, "![[{file}|{alt}]]");
        }
        last = e + 1;
    }
    out.push_str(&md[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_parse_and_join() {
        let u = HttpUrl::parse("HTTPS://Example.com:8443/a/b/c.html?x=1#f").unwrap();
        assert_eq!((u.https, u.host.as_str(), u.port, u.rest.as_str()), (true, "example.com", 8443, "/a/b/c.html?x=1#f"));
        assert_eq!(u.origin(), "https://example.com:8443");
        assert_eq!(u.join("d.png"), "https://example.com:8443/a/b/d.png");
        assert_eq!(u.join("../d.png"), "https://example.com:8443/a/d.png");
        assert_eq!(u.join("../../../../d.png"), "https://example.com:8443/d.png");
        assert_eq!(u.join("/root?q"), "https://example.com:8443/root?q");
        assert_eq!(u.join("//cdn.example.com/i.png"), "https://cdn.example.com/i.png");
        assert_eq!(u.join("?y=2"), "https://example.com:8443/a/b/c.html?y=2");
        assert_eq!(u.join("#g"), "https://example.com:8443/a/b/c.html?x=1#g");
        assert_eq!(u.join("mailto:a@b.c"), "mailto:a@b.c");
        assert_eq!(HttpUrl::parse("http://[::1]:8080").unwrap().host, "::1");
        assert_eq!(HttpUrl::parse("http://h").unwrap().rest, "/");
        for bad in
            ["file:///etc/passwd", "ftp://x", "http://user:pw@host/", "http:///x", "javascript:alert(1)", "http://h:99999/", "http://a b/"]
        {
            assert!(HttpUrl::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn private_addresses_are_forbidden() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "::127.0.0.1",
        ] {
            assert!(is_forbidden(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["93.184.216.34", "1.1.1.1", "2606:4700::1111"] {
            assert!(!is_forbidden(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn titles_lose_the_site_name() {
        assert_eq!(clean_title("Ropes | Example Blog", Some("Example Blog"), "blog.example.com"), "Ropes");
        assert_eq!(clean_title("Ropes - example", None, "example.com"), "Ropes");
        assert_eq!(clean_title("A - B", None, "other.org"), "A - B");
    }

    #[test]
    fn charsets() {
        assert_eq!(decode(b"d\xe9j\xe0", "text/html; charset=ISO-8859-1"), "déjà");
        assert_eq!(decode(b"<meta charset=\"windows-1252\">d\xe9j\xe0", "text/html"), "<meta charset=\"windows-1252\">déjà");
        assert_eq!(decode("déjà".as_bytes(), "text/html"), "déjà");
        assert_eq!(decode(b"\xef\xbb\xbfhi", ""), "hi");
    }

    #[test]
    fn images_are_recognised_and_embedded() {
        assert_eq!(image_ext(b"\x89PNG\r\n\x1a\n...."), None, "the magic number alone isn't enough");
        let mut png = Vec::new();
        image::RgbImage::new(2, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        assert_eq!(image_ext(&png), Some("png"));
        assert_eq!(image_ext(b"<?xml version='1.0'?><svg xmlns='x'/>"), None, "SVG is never kept");
        assert!(looks_like_svg(b"<?xml version='1.0'?><svg xmlns='x'/>"));
        assert_eq!(image_ext(b"BM#!/bin/sh\necho arbitrary payload"), None, "not a BMP, and BMP isn't kept");
        assert_eq!(image_ext(b"GIF89a<script>alert(1)</script>"), None);
        assert_eq!(image_ext(b"<html>"), None);
        assert_eq!(decode_data_uri("data:image/png;base64,iVBORw0KGgo=", 100).unwrap()[..4], *b"\x89PNG");
        assert_eq!(decode_data_uri("data:text/html;base64,PGI+", 100), None);
        assert_eq!(decode_data_uri("data:image/png;base64,iVBORw0KGgo=", 2), None);
        assert_eq!(image_name("https://x/a/My%20Pic.final.PNG?w=1", "png"), "My-20Pic-final");
        let names = std::collections::HashMap::from([("https://x/a.png".to_string(), "a.png".to_string())]);
        assert_eq!(embed_images("x ![A cat](https://x/a.png \"t\") y ![](https://x/a.png)", &names), "x ![[a.png|A cat]] y ![[a.png]]");
        assert_eq!(embed_images("[link](https://x/a.png)", &names), "[link](https://x/a.png)", "links stay links");
    }

    /// The plain-text fallback's spacing, exactly: one space where the page
    /// has whitespace between words or nodes, none where it has none, and a
    /// blank line before each block.
    #[test]
    fn plain_text_keeps_the_spacing_of_the_page() {
        let text = |html: &str| plain_text(&converter().html_to_tree(html).expect("parses"));
        // Adjacent text nodes stay joined.
        assert_eq!(text("<b>a</b><i>b</i>"), "ab");
        // Space at the start of a node, after a word.
        assert_eq!(text("<b>a</b> b"), "a b");
        // Space at the end of a node, before a word.
        assert_eq!(text("<b>a </b><i>b</i>"), "a b");
        // Both, and a node of whitespace only: still one space.
        assert_eq!(text("<b>a </b> <i> b</i>"), "a b");
        assert_eq!(text("<b>a</b>   <i>b</i>"), "a b");
        // Runs of whitespace inside a node become one space; none is added before the first word.
        assert_eq!(text("one  two\n three"), "one two three");
        // A single trailing space is kept.
        assert_eq!(text("<b>end </b>"), "end ");
        // A block right at the start, and space after a block boundary is dropped.
        assert_eq!(text("<p>x</p><p> y</p>"), "\n\nx\n\ny");
        // Markdown's characters are escaped.
        assert_eq!(text("<b>*a* [b]</b>"), "\\*a\\* \\[b\\]");
    }

    #[test]
    fn deep_markup_becomes_plain_text_without_overflowing() {
        // On a test thread's 2 MiB stack: the converter alone overflows at
        // about 1,200 nested `div`s and 500 nested lists.
        for (open, close) in [("<div>", "</div>"), ("<ul><li>a ", "</li></ul>"), ("<blockquote><b>", "</b></blockquote>")] {
            let html = format!(
                "<p>Top *text*</p>{}<script>LEAK</script><style>LEAK</style>deep [text] here{}<p>after</p>",
                open.repeat(10_000),
                close.repeat(10_000)
            );
            let md = to_markdown(&html);
            assert!(
                md.contains("Top \\*text\\*") && md.contains("deep \\[text\\] here") && md.contains("after"),
                "{}",
                &md[..md.len().min(300)]
            );
            assert!(!md.contains("LEAK"));
        }
        // Up to the limit, the converter runs as before.
        let html = format!("{}**{}", "<div>".repeat(MAX_NESTING - 3), "</div>".repeat(MAX_NESTING - 3));
        assert_eq!(to_markdown(&format!("<p><b>bold</b></p>{html}")).trim(), "**bold**\n\n\\*\\*");
    }

    fn page(body: &str) -> Article {
        extract(&format!("<html><head><title>T</title></head><body>{body}</body></html>"), &HttpUrl::parse("https://e.com/a/b").unwrap())
    }

    /// A link or image to script or other `data:` is dropped, its text kept,
    /// whatever its case and whatever whitespace or control characters it
    /// carries; a `data:image/…` image and ordinary links stay.
    #[test]
    fn script_and_data_targets_are_dropped_keeping_the_text() {
        let base = HttpUrl::parse("https://e.com/a/b").unwrap();
        for target in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            " \tjavascript:alert(1)",
            "\u{1}javascript:alert(1)",
            "java\tscript:alert(1)",
            "<javascript:alert(1)>",
            "vbscript:msgbox(1)",
            "VBSCRIPT:msgbox(1)",
            "data:text/html;base64,PHNjcmlwdD4=",
            "DATA:text/html,x",
            "javascript:alert(1) \"title\"",
            "file:///etc/passwd",
            "FTP://files.example/x",
            "about:blank",
        ] {
            assert_eq!(absolutize(&format!("a [click]({target}) b"), &base), "a click b", "{target:?}");
            assert_eq!(absolutize(&format!("![pic]({target})"), &base), "pic", "{target:?}");
        }
        assert_eq!(absolutize("![p](data:image/png;base64,iVBOR)", &base), "![p](data:image/png;base64,iVBOR)");
        assert_eq!(absolutize("[mail](mailto:a@b.example) [rel](c/d:e)", &base), "[mail](mailto:a@b.example) [rel](https://e.com/a/c/d:e)");
        // An autolink to a script is text; one to the web stays.
        assert_eq!(
            absolutize("<javascript:alert(1)> <JavaScript:x> <https://x.org/>", &base),
            "\\<javascript:alert(1)> \\<JavaScript:x> <https://x.org/>"
        );
        assert_eq!(absolutize("\\<javascript:x>", &base), "\\<javascript:x>", "already text");
        assert_eq!(absolutize("[p](data:image/png;base64,iVBOR)", &base), "p", "a link to data: is dropped, even an image's");
        // An image inside a dropped link stays, made absolute.
        assert_eq!(absolutize("[![p](x.png)](javascript:go())", &base), "![p](https://e.com/a/x.png)");
        assert_eq!(absolutize("[ok](/x) [js](javascript:x) [also](y)", &base), "[ok](https://e.com/x) js [also](https://e.com/a/y)");
        // Through the whole capture: nothing of the scripts reaches the note.
        let a = page(
            "<p>Read <a href=\"javascript:alert(1)\">this</a>, <a href=\" JavaScript:alert(2)\">that</a>, \
             <a href=\"&#1;javascript:alert(3)\">more</a>, <a href=\"vbscript:x\">old</a> and \
             <a href=\"data:text/html,&lt;script&gt;\">data</a>, or <a href=\"/ok\">fine</a>.</p>\
             <p><img src=\"javascript:alert(4)\" alt=\"pic\"></p>",
        );
        // Every link left is to the web (`&#1;javascript:` is no scheme to a browser either: a
        // relative path, made absolute).
        for (s, e, _) in link_targets(&a.markdown) {
            assert!(target_url(&a.markdown[s..e]).starts_with("https://e.com/"), "{}", a.markdown);
        }
        let md = a.markdown.to_lowercase();
        assert!(!md.contains("(javascript:") && !md.contains("vbscript:") && !md.contains("data:"), "{}", a.markdown);
        for word in ["this", "that", "more", "old", "data", "[fine](https://e.com/ok)"] {
            assert!(a.markdown.contains(word), "{word}: {}", a.markdown);
        }
    }

    /// Escaped brackets are text: `\[text\](x)` stays as written.
    #[test]
    fn escaped_brackets_are_not_links() {
        let base = HttpUrl::parse("https://e.com/a/b").unwrap();
        for md in ["\\[text\\](x)", "\\[text](x)", "[a\\](x)", "\\[t\\](javascript:x)"] {
            assert_eq!(absolutize(md, &base), md);
            assert!(link_targets(md).is_empty(), "{md}");
        }
        // An escaped backslash before the bracket: a link again.
        assert_eq!(absolutize("\\\\[t](x)", &base), "\\\\[t](https://e.com/a/x)");
        // From a page: the text "[text](x)" stays text.
        let a = page("<p>Write [text](x) for a link.</p>");
        assert!(a.markdown.contains("\\[text\\](x)"), "{}", a.markdown);
    }

    /// The nesting scan counts elements, not void tags, comments or the
    /// text of a script.
    #[test]
    fn nesting_is_measured_by_a_tag_scan() {
        let deep = |n: usize| format!("{}x{}", "<div>".repeat(n), "</div>".repeat(n));
        assert!(!nests_deeper_than(&deep(256), 256));
        assert!(nests_deeper_than(&deep(257), 256));
        assert!(nests_deeper_than(&deep(10_000), 256));
        let flat = format!("{}{}", "<p>a</p><br><img src=x><hr/><!-- <div><div> -->".repeat(5_000), "<div>");
        assert!(!nests_deeper_than(&flat, 2));
        let script = format!("<script>{}</script><div>", "<div>".repeat(500));
        assert!(!nests_deeper_than(&script, 2));
        assert!(nests_deeper_than("<div><DIV><section>", 2), "any case");
    }

    /// A page nested deeper than the limit skips the article step: the
    /// whole body is kept, at once.
    #[test]
    fn deeply_nested_pages_skip_the_article_step() {
        let article = "<article><h1>Ropes</h1><p>Ropes make undo cheap. ".repeat(3) + "</p></article>";
        let shallow = page(&format!("<div><nav>menu</nav>{article}</div>"));
        assert!(!shallow.whole_page && shallow.markdown.contains("undo cheap"), "{shallow:?}");
        // Deeper than the limit: the article step is skipped (it took about 30 s at this depth).
        let n = 10_000;
        let t = Instant::now();
        let deep = page(&format!("{}{article}{}", "<div>".repeat(n), "</div>".repeat(n)));
        assert!(deep.whole_page && deep.markdown.contains("undo cheap"), "{deep:?}");
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    #[test]
    fn markdown_is_tidied_and_absolute() {
        let base = HttpUrl::parse("https://e.com/blog/post").unwrap();
        assert_eq!(
            absolutize("[a](../x \"t\") ![b](img.png) [c](#top) [d](https://o.org/)", &base),
            "[a](https://e.com/x \"t\") ![b](https://e.com/blog/img.png) [c](#top) [d](https://o.org/)"
        );
        assert_eq!(tidy("\n\na  \n\n\n\nb\n```\nx  \n\n\n```\n\n"), "a\n\nb\n```\nx  \n\n\n```\n");
    }
}
