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
//!    A page whose elements nest more than 256 deep, or whose parse makes
//!    more than 200,000 elements or far more elements than it has bytes
//!    (formatting elements re-opened block after block), is kept as plain
//!    text: html5ever's tree builder, with the options the real parse uses,
//!    counts it first without building a document (for at most 1 s plus
//!    1 s per MiB, up to 4 s). Pages over 2 MiB, or with more than 50,000
//!    characters written back as entities, skip Readability, and the whole
//!    step is given 10 s before the page is kept as plain text.
//! 4. `htmd` converts it to Markdown; links and images are made absolute,
//!    and a link or image to anything but http, https and mailto (and a
//!    `data:image/…` image) is dropped, keeping its text, judged by the
//!    target a Markdown parser decodes (`safe_links`).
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

mod markup;
mod safe_links;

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
    NothingToKeep,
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
            Self::NothingToKeep => f.write_str("there is no text here to save"),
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
            Self::NothingToKeep => "empty",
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

/// `p`, tunnelling plain `http://` too (CONNECT). Since 3.6.1 `ureq` would
/// forward those requests instead, and then the proxy's own error pages
/// (`403`, `407`) look like the page's replies. `None` when `p` has no say
/// over `url` (`NO_PROXY`).
fn tunnel(p: &ureq::Proxy, url: &str) -> Option<ureq::Proxy> {
    if url.parse().is_ok_and(|uri| p.is_no_proxy(&uri)) {
        return None;
    }
    let mut b = ureq::Proxy::builder(p.protocol()).host(p.host()).port(p.port()).resolve_target(p.resolve_target()).force_tunnel(true);
    if let Some(name) = p.username() {
        b = b.username(name);
    }
    if let Some(password) = p.password() {
        b = b.password(password);
    }
    Some(b.build().unwrap_or_else(|_| p.clone()))
}

fn agent(opts: &FetchOptions, url: &str, direct: bool, timeout: Duration) -> ureq::Agent {
    // A proxy connects for us, past the connect-time check (see the module
    // docs); the pre-check in `fetch` still applies, and local addresses
    // (allowed with `allow_private`) never use one.
    let proxy = if direct { None } else { opts.proxy.as_deref().map_or_else(ureq::Proxy::try_from_env, |p| ureq::Proxy::new(p).ok()) };
    let proxy = proxy.and_then(|p| tunnel(&p, url));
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
        let mut res = agent(opts, &current.as_string(), local, left).get(current.as_string()).call().map_err(|e| match e {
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
        // As `dom_smoothie` parses, and the cost check counts ([`markup::parse_opts`]).
        .scripting_enabled(false)
        .build()
}

/// Element nesting beyond which a page is kept as plain text, without the
/// article step or the converter. The converter recurses once per level,
/// so a hostile page nested thousands deep would overflow the stack and
/// abort the process; conversion runs on its own [`EXTRACT_STACK`] thread,
/// which this depth fits with room to spare in a debug build. The article
/// step's time grows steeply with depth. Real pages stay far below this.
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
    let mut out = String::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.node_type() {
            htmd::node::NodeType::Text => push_text(&mut out, &node.text().map_or_default(|t| t.to_string())),
            htmd::node::NodeType::Element => {
                let tag = node.tag_name().unwrap_or_default();
                if SKIP_TAGS.contains(&tag) {
                    continue;
                }
                open_tag(&mut out, tag);
                push_children(&mut stack, &node);
            }
            _ => push_children(&mut stack, &node),
        }
    }
    out
}

/// Elements that start a block of plain text.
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

/// What the start of element `tag` puts in plain text: a blank line before
/// a block, a space before a table cell.
fn open_tag(out: &mut String, tag: &str) {
    if BLOCKS.contains(&tag) {
        out.push_str("\n\n");
    } else if matches!(tag, "td" | "th") && !out.is_empty() && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
}

/// Add a text node to plain text: runs of whitespace as one space, and
/// Markdown's characters escaped, `&` (an entity) included; at the start of
/// a line also `-`, `+` and `=` (a list or a heading underline) and the
/// `.` or `)` of `1.` (a numbered list).
fn push_text(out: &mut String, text: &str) {
    if text.starts_with(char::is_whitespace) && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
    for (i, word) in text.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let line_start = out.is_empty() || out.ends_with('\n');
        if line_start && word.starts_with(['-', '+', '=']) {
            out.push('\\');
        }
        let digits = word.bytes().take_while(u8::is_ascii_digit).count();
        let list_mark = line_start && digits > 0 && word[digits..].starts_with(['.', ')']);
        for (j, c) in word.char_indices() {
            if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '~' | '|' | '&') || (list_mark && j == digits) {
                out.push('\\');
            }
            out.push(c);
        }
    }
    if text.ends_with(char::is_whitespace) && !text.trim().is_empty() {
        out.push(' ');
    }
}

/// More elements than this in the parse (or more than one per byte of the
/// page past a tenth of it), and a page is kept as plain text: formatting
/// elements left open are copied into every later block (250 left open and
/// 20,000 paragraphs made five million, taking seconds and growing to
/// gigabytes within the page size limit). Real pages make far fewer.
const MAX_ELEMENTS: usize = 200_000;

/// `html`'s text as escaped plain text, from its tokens (no parser, no
/// tree): for pages the parser can't take in bounded time or memory.
#[cfg(test)]
fn scanned_text(html: &str) -> String {
    markup::text(html, Duration::MAX).0
}

/// What ends plain text read only in part (the reading took too long).
const NOT_ALL_READ: &str = "(The rest of this page wasn't captured: it took too long to read.)";

/// The stack the conversion runs on: the parser and the converter recurse
/// once per element level, and a debug build needs about 1.25 MiB at
/// [`MAX_NESTING`] (`<code>` 256 deep), more than a Windows main thread has.
const EXTRACT_STACK: usize = 8 * 1024 * 1024;

/// Longest [`extract`] waits for the article; then the page is kept as
/// plain text.
const EXTRACT_TIME: Duration = Duration::from_secs(10);

/// Pages larger than this skip the article step (Readability), whose time
/// grows faster than the page; the converter takes the whole body.
const MAX_ARTICLE_BYTES: usize = 2 * 1024 * 1024;

/// Pages whose parse has more characters a serialiser writes back as
/// entities (`&`, `<`, `>`, no-break spaces, quotes in attributes) than
/// this skip the article step too: Readability's time grows with the
/// square of them in a text (3.2 MB of `a&b ` took 36 s, 2 MB of
/// no-break spaces 60 s).
const MAX_ARTICLE_ENTITIES: usize = 50_000;

/// Extraction workers given up on (still running past the time limit)
/// beyond which a capture doesn't start another: its page is kept as plain
/// text at once, so slow pages can't pile up threads.
const MAX_ABANDONED: usize = 2;

/// Workers given up on and still running.
static ABANDONED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Keep the article of `html` (from `url`) as Markdown.
///
/// Runs on a thread of its own with an 8 MiB stack, whatever the caller's
/// stack, and waits for it at most 10 seconds: a page that takes
/// longer (or a thread that can't start, or fails) is kept as plain text,
/// read on the calling thread in bounded time. A worker given up on can't
/// be stopped: it runs until the step it is in ends, which for a hostile
/// page can be long, and its result is dropped. While two such workers
/// run, a capture keeps its page as plain text without starting another.
pub fn extract(html: &str, url: &HttpUrl) -> Article {
    extract_within(html, url, EXTRACT_TIME, markup::Limits::for_page(html.len()), extract_here, &ABANDONED)
}

/// [`extract`]: `work` on a worker, waited for at most `limit`, reading
/// within `limits`, with `abandoned` counting workers given up on.
fn extract_within(
    html: &str,
    url: &HttpUrl,
    limit: Duration,
    limits: markup::Limits,
    work: fn(&str, &HttpUrl, markup::Limits) -> Article,
    abandoned: &'static std::sync::atomic::AtomicUsize,
) -> Article {
    use std::sync::atomic::{AtomicU8, Ordering};
    const RUNNING: u8 = 0;
    const DONE: u8 = 1;
    const GIVEN_UP: u8 = 2;
    if abandoned.load(Ordering::SeqCst) >= MAX_ABANDONED {
        return whole_page_as_text(html, url, limits);
    }
    let state = std::sync::Arc::new(AtomicU8::new(RUNNING));
    let (tx, rx) = std::sync::mpsc::channel();
    let (page, at, seen) = (html.to_string(), url.clone(), std::sync::Arc::clone(&state));
    let spawned = std::thread::Builder::new().name("quire-web-extract".into()).stack_size(EXTRACT_STACK).spawn(move || {
        /// Marks the work done, also when it panics; a worker given up on
        /// stops counting.
        struct Finish(std::sync::Arc<AtomicU8>, &'static std::sync::atomic::AtomicUsize);
        impl Drop for Finish {
            fn drop(&mut self) {
                if self.0.swap(DONE, Ordering::SeqCst) == GIVEN_UP {
                    self.1.fetch_sub(1, Ordering::SeqCst);
                }
            }
        }
        let _finish = Finish(seen, abandoned);
        // The caller may have stopped waiting: then nobody wants the article.
        tx.send(work(&page, &at, limits)).ok()
    });
    if spawned.is_err() {
        return whole_page_as_text(html, url, limits);
    }
    if let Ok(a) = rx.recv_timeout(limit) {
        return a;
    }
    // Count the worker as given up on, unless it finished meanwhile.
    abandoned.fetch_add(1, Ordering::SeqCst);
    if state.compare_exchange(RUNNING, GIVEN_UP, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        abandoned.fetch_sub(1, Ordering::SeqCst);
    }
    whole_page_as_text(html, url, limits)
}

/// The body of `html`, or all of it without a `<body>`.
fn body_of(html: &str) -> &str {
    html.find("<body")
        .and_then(|i| html[i..].find('>').map(|j| i + j + 1))
        .map_or(html, |start| &html[start..html.rfind("</body>").filter(|&e| e >= start).unwrap_or(html.len())])
}

/// The whole body as plain text, from a scan: no parser runs.
fn whole_page_as_text(html: &str, url: &HttpUrl, limits: markup::Limits) -> Article {
    plain_page(html, url, markup::text(body_of(html), limits.text))
}

/// A page as the plain `text` read from it (and whether that is all of it):
/// text read only in part ends with [`NOT_ALL_READ`].
fn plain_page(html: &str, url: &HttpUrl, (text, all): (String, bool)) -> Article {
    let mut markdown = absolutize(&tidy(&text), url);
    if !all {
        if !markdown.is_empty() {
            markdown.push('\n');
        }
        markdown.push_str(NOT_ALL_READ);
        markdown.push('\n');
    }
    let title = title_tag(html).filter(|t| !t.trim().is_empty()).map_or_else(|| url.site(), |t| clean_title(&t, None, &url.site()));
    Article { title, byline: None, published: None, site_name: None, markdown, whole_page: true }
}

/// [`extract`] on the calling thread, reading within `limits`.
fn extract_here(html: &str, url: &HttpUrl, limits: markup::Limits) -> Article {
    let Ok(entities) = markup::measure(html, MAX_NESTING, MAX_ELEMENTS, limits.count) else {
        return whole_page_as_text(html, url, limits);
    };
    let page_url = url.as_string();
    let reasonable = html.len() <= MAX_ARTICLE_BYTES && entities <= MAX_ARTICLE_ENTITIES;
    let parsed = if reasonable {
        dom_smoothie::Readability::new(html, Some(page_url.as_str()), None).and_then(|mut r| r.parse()).ok()
    } else {
        None
    };
    let (title, byline, published, site_name, content, whole_page) = match parsed {
        Some(a) if a.length > 0 => (a.title, a.byline, a.published_time, a.site_name, a.content.to_string(), false),
        _ => (title_tag(html).unwrap_or_default(), None, None, None, body_of(html).to_string(), true),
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
                out.push((start, j, image));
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

/// Make every link and image target absolute, then drop each link, image,
/// autolink and reference definition whose target isn't [`safe_target`]
/// (a scheme other than http, https and mailto, or `data:` but for an
/// image), keeping its text, as a Markdown parser reads the result
/// ([`safe_links`]).
fn absolutize(md: &str, base: &HttpUrl) -> String {
    let mut out = String::with_capacity(md.len());
    let mut last = 0;
    for (s, e, image) in link_targets(md) {
        let target = &md[s..e];
        let url = target_url(target);
        if url.starts_with("data:") || url.starts_with('#') || !safe_target(url, image) {
            continue;
        }
        let abs = base.join(url);
        if abs != url {
            out.push_str(&md[last..s]);
            out.push_str(&target.replacen(url, &abs, 1));
            last = e;
        }
    }
    out.push_str(&md[last..]);
    safe_links::drop_unsafe_links(&out)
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

/// A page served as plain text (from `url`): a `text` code block, titled
/// by the last part of its path.
fn plain_text_page(text: &str, url: &HttpUrl) -> Article {
    let mut a = extract_markdown("", url);
    a.markdown = format!("```text\n{}\n```\n", text.trim_end().replace("```", "ʼʼʼ"));
    a
}

/// A page served as Markdown (from `url`): its links pass the same check as
/// a converted page's, and its title is the last part of its path.
pub fn extract_markdown(text: &str, url: &HttpUrl) -> Article {
    let title = url.rest.rsplit('/').find(|s| !s.is_empty()).map_or_else(|| url.site(), str::to_string);
    Article { title, byline: None, published: None, site_name: None, markdown: absolutize(text, url), whole_page: true }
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
            if mime == "text/plain" { plain_text_page(&text, &page.url) } else { extract_markdown(&text, &page.url) }
        }
        other => return Err(WebError::NotAPage(other.to_string())),
    };
    Ok(with_images(page.url, article, opts, &mut |_| None))
}

pub fn article_from_browser(url: &str, html: &str, selection: Option<&str>, opts: &FetchOptions) -> Result<(HttpUrl, Article), WebError> {
    let url = HttpUrl::parse(url)?;
    if (html.len() + selection.map_or(0, str::len)) as u64 > opts.max_page_bytes {
        return Err(WebError::TooLarge(opts.max_page_bytes));
    }
    let mut article = extract(html, &url);
    if let Some(part) = selection {
        let limits = markup::Limits::for_page(part.len());
        article.markdown = extract_within(part, &url, EXTRACT_TIME, limits, selection_here, &ABANDONED).markdown;
        article.whole_page = false;
    }
    if article.markdown.trim().is_empty() {
        return Err(WebError::NothingToKeep);
    }
    Ok((url, article))
}

fn selection_here(html: &str, url: &HttpUrl, limits: markup::Limits) -> Article {
    if markup::measure(html, MAX_NESTING, MAX_ELEMENTS, limits.count).is_err() {
        return whole_page_as_text(html, url, limits);
    }
    let markdown = absolutize(&tidy(&to_markdown(html)), url);
    Article { title: String::new(), byline: None, published: None, site_name: None, markdown, whole_page: false }
}

pub fn image_sources(article: &Article, max: usize) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    link_targets(&article.markdown)
        .into_iter()
        .filter(|(_, _, is_image)| *is_image)
        .map(|(s, e, _)| target_url(&article.markdown[s..e]).to_string())
        .filter(|src| seen.insert(src.clone()))
        .take(max)
        .collect()
}

pub fn with_images(
    url: HttpUrl,
    article: Article,
    opts: &FetchOptions,
    image_from_browser: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Captured {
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
        let bytes = if let Some(b) = image_from_browser(&src).filter(|b| b.len() as u64 <= opts.max_image_bytes) {
            b
        } else if src.starts_with("data:") {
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
    Captured { url, article, images, warnings }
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
    fn a_page_and_its_selection_share_one_size_limit() {
        let (html, selection) = ("<p>A page.</p>", "<b>Part</b>");
        let limited_to = |bytes: usize| {
            let opts = FetchOptions { max_page_bytes: bytes as u64, ..FetchOptions::default() };
            article_from_browser("https://example.org/", html, Some(selection), &opts)
        };
        let both = html.len() + selection.len();
        assert!(limited_to(both).is_ok());
        let refusal = limited_to(both - 1).unwrap_err();
        assert_eq!(refusal.code(), "too_large");
        assert!(refusal.to_string().starts_with("the page is larger than"), "{refusal}");
    }

    #[test]
    fn a_private_page_is_read_from_the_browser_and_never_fetched() {
        let png = decode_data_uri(
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
            1000,
        )
        .unwrap();
        let opts = FetchOptions::default();
        let prose =
            "<p>Ropes store text in a tree, so an edit in the middle of a long note costs little, whatever its length.</p>".repeat(6);
        let html = format!(
            "<html><head><title>Ropes</title><meta name=author content=Asha></head><body><article><h1>Ropes</h1>{prose}<img src=/r.png></article></body></html>"
        );
        let (url, article) = article_from_browser("http://127.0.0.1:1/wiki/ropes", &html, None, &opts).unwrap();
        assert!(article.markdown.contains("Ropes store text"), "{}", article.markdown);
        assert_eq!(image_sources(&article, 20), ["http://127.0.0.1:1/r.png"]);
        let c = with_images(url.clone(), article.clone(), &opts, &mut |_| Some(png.clone()));
        assert_eq!((c.images.len(), c.warnings.len()), (1, 0), "{:?}", c.warnings);
        assert_eq!(with_images(url.clone(), article.clone(), &opts, &mut |_| Some(b"<svg onload=x>".to_vec())).images.len(), 0);
        assert_eq!(with_images(url, article, &opts, &mut |_| None).images.len(), 0);

        let part = "<p>An <b>edit</b> costs <a href=/cost>little</a> <a href='javascript:x()'>now</a>.</p>";
        let (_, a) = article_from_browser("https://example.org/ropes", &html, Some(part), &opts).unwrap();
        assert_eq!(a.markdown.trim(), "An **edit** costs [little](https://example.org/cost) now.");
        assert_eq!(a.title, "Ropes", "the page's own title");
        assert_eq!(article_from_browser("https://example.org/", &html, Some("<p> </p>"), &opts), Err(WebError::NothingToKeep));
        assert!(matches!(article_from_browser("file:///etc/passwd", &html, None, &opts), Err(WebError::BadUrl(_))));
    }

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

    /// Plain text keeps table cells apart and escapes what would be
    /// Markdown: an entity, and a list or heading mark at a line's start.
    #[test]
    fn plain_text_escapes_line_starts_and_entities() {
        let tree = |html: &str| plain_text(&converter().html_to_tree(html).expect("parses"));
        let scan = |html: &str| scanned_text(html);
        for text in [tree, scan] {
            assert_eq!(text("<table><tr><td>a</td><td>b</td><th>c</th></tr></table>"), "\n\na b c");
            assert_eq!(text("<p>Tom &amp;amp; Jerry &amp; co</p>"), "\n\nTom \\&amp; Jerry \\& co");
            assert_eq!(
                text("<p>- not a list</p><p>+ nor this</p><p>1. nor this</p><p>2) or this</p><p>== no heading</p>"),
                "\n\n\\- not a list\n\n\\+ nor this\n\n1\\. nor this\n\n2\\) or this\n\n\\== no heading"
            );
            assert_eq!(text("<p>a - b + c 1. d</p>"), "\n\na - b + c 1. d", "only at the start of a line");
        }
    }

    /// The plain text of a page read by its tokens: comments, declarations
    /// and the text of scripts and other skipped elements are not text,
    /// entities are decoded (and escaped again), quotes are read as the
    /// parser reads them.
    #[test]
    fn scanned_text_reads_the_tokens() {
        assert_eq!(
            scanned_text("<!DOCTYPE html><P class='a>b'>x<br/><!-- <b> --><script>if (a<b) {}</script><IMG src=y>< 3</p>"),
            "\n\nx\n\n\\< 3"
        );
        assert_eq!(scanned_text("<p>keep<script>LEAK</script><svg><svg>LEAK</svg>LEAK</svg> this &lt;b&gt;</p>"), "\n\nkeep this \\<b\\>");
        assert_eq!(scanned_text("<p a=b\">one</p><!-->two<!-- x -->"), "\n\nonetwo");
        assert_eq!(scanned_text("<xmp><b>raw</b></xmp><noscript>LEAK</noscript>"), "\\<b\\>raw\\</b\\>");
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
        // A control character in a target makes no link at all to a Markdown
        // parser: the text stays as written.
        let md = "a [click](\u{1}javascript:alert(1)) b";
        assert_eq!(absolutize(md, &base), md);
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

    /// The guard measures the parse itself: depth counts `html` and `body`,
    /// void elements, comments and a script's text don't nest, `p`, `li`
    /// and cells close as the parser closes them.
    #[test]
    fn the_cost_check_measures_the_parse() {
        let deep = |html: &str, limit: usize| markup::costly(html, limit, usize::MAX) == Some(markup::Costly::Deep);
        let divs = |n: usize| format!("{}x{}", "<div>".repeat(n), "</div>".repeat(n));
        assert!(!deep(&divs(254), 256));
        assert!(deep(&divs(255), 256));
        assert!(deep(&divs(10_000), 256));
        let flat = format!("{}{}", "<p>a</p><br><img src=x><hr/><!-- <div><div> -->".repeat(5_000), "<div>");
        assert!(!deep(&flat, 3));
        let script = format!("<script>{}</script><div>", "<div>".repeat(500));
        assert!(!deep(&script, 3));
        assert!(deep("<div><DIV><section>", 4), "any case");
        let unclosed = "<p>a<p>b<ul><li>c<li>d</ul><dl><dt>e<dd>f<dt>g</dl><table><tr><td>h<td>i<tr><td>j</table>".repeat(500);
        assert!(!deep(&unclosed, 8), "unclosed");
        // `<div/>` is not empty in HTML; `<svg/>` is.
        assert!(deep(&"<div/>".repeat(300), 256));
        assert!(!deep(&"<svg/>".repeat(300), 256));
        // A bare table implies `tbody` and `tr` around a cell: html, body, table, tbody, tr, td.
        assert!(deep("<table><td>", 5));
        assert!(!deep("<table><td>", 6));
        // With scripting off, `noscript` holds elements.
        assert!(deep(&format!("<noscript>{}", "<div>".repeat(1_000)), 256));
        // Elements: too many, or many more than bytes.
        let large = |html: &str, most: usize| markup::costly(html, usize::MAX, most) == Some(markup::Costly::Large);
        assert!(large(&"<i></i>".repeat(2_000), 1_000));
        assert!(!large(&"<i></i>".repeat(2_000), 10_000));
        let mut reopened = String::from("<p>");
        for i in 0..250 {
            let _ = write!(reopened, "<b id={i}>");
        }
        reopened.push_str("</p>");
        reopened.push_str(&"<p>x</p>".repeat(2_000));
        assert!(large(&reopened, 200_000), "each paragraph re-opens 250 elements");
        assert!(!large(&"<p><b>x</p>".repeat(65), 200_000));
    }

    /// A page the worker doesn't finish in time is kept as plain text, read
    /// on the calling thread.
    #[test]
    fn a_page_not_extracted_in_time_is_kept_as_text() {
        static GIVEN_UP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let html =
            format!("<html><head><title>T</title></head><body><p>First <b>words</b>.</p>{}</body></html>", "<p>more</p>".repeat(20_000));
        let url = HttpUrl::parse("https://e.com/a/b").unwrap();
        let t = Instant::now();
        let a = extract_within(&html, &url, Duration::ZERO, markup::Limits::NONE, extract_here, &GIVEN_UP);
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert!(a.whole_page && a.markdown.starts_with("First words."), "{}", &a.markdown[..40]);
        let a = extract_within(&html, &url, Duration::from_mins(1), markup::Limits::NONE, extract_here, &GIVEN_UP);
        assert!(a.markdown.contains("**words**"), "in time: converted");
    }

    /// While two workers given up on still run, a capture keeps its page as
    /// plain text at once, without starting another; once they end, the
    /// next capture runs as usual.
    #[test]
    fn workers_given_up_on_are_capped() {
        static GIVEN_UP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn slow(_: &str, url: &HttpUrl, _: markup::Limits) -> Article {
            std::thread::sleep(Duration::from_millis(1500));
            extract_markdown("slow", url)
        }
        fn fast(_: &str, url: &HttpUrl, _: markup::Limits) -> Article {
            extract_markdown("from the worker", url)
        }
        let url = HttpUrl::parse("https://e.com/a/b").unwrap();
        let html = "<html><body><p>Page text.</p></body></html>";
        for _ in 0..2 {
            assert!(extract_within(html, &url, Duration::ZERO, markup::Limits::NONE, slow, &GIVEN_UP).markdown.contains("Page text."));
        }
        assert_eq!(GIVEN_UP.load(std::sync::atomic::Ordering::SeqCst), 2);
        let t = Instant::now();
        let a = extract_within(html, &url, Duration::from_mins(1), markup::Limits::NONE, fast, &GIVEN_UP);
        assert!(t.elapsed() < Duration::from_millis(500) && a.markdown.contains("Page text."), "{a:?}");
        // The slow ones end, and stop counting.
        let t = Instant::now();
        while GIVEN_UP.load(std::sync::atomic::Ordering::SeqCst) > 0 && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(extract_within(html, &url, Duration::from_mins(1), markup::Limits::NONE, fast, &GIVEN_UP).markdown, "from the worker");
    }

    /// Plain text read only in part says so at its end.
    #[test]
    fn text_read_in_part_says_so() {
        let url = HttpUrl::parse("https://e.com/a/b").unwrap();
        let html = "<p>word</p>".repeat(2_000);
        let (text, all) = markup::text(&html, Duration::ZERO);
        assert!(!all && text.contains("word") && text.len() < 2_000 * 6);
        let a = plain_page(&html, &url, (text, all));
        assert!(a.markdown.ends_with(&format!("\n\n{NOT_ALL_READ}\n")), "{}", a.markdown);
        let a = plain_page(&html, &url, markup::text(&html, Duration::MAX));
        assert!(!a.markdown.contains(NOT_ALL_READ));
        // Characters written back as entities are counted from the parse.
        assert_eq!(markup::measure("<p a='x&amp;y\"'>a&amp;b&lt;c&nbsp;d\u{a0}e</p>", 256, 1_000, Duration::MAX), Ok(6));
    }

    /// The deepest element (`html` is 1) and the number of elements of the
    /// tree the converter parses.
    fn real_counts(html: &str) -> (usize, usize) {
        let tree = converter().html_to_tree(html).expect("parses");
        let (mut deepest, mut elements) = (0, 0);
        let mut stack = vec![(tree.root(), 0usize)];
        while let Some((node, depth)) = stack.pop() {
            let here = depth + usize::from(node.node_type() == htmd::node::NodeType::Element);
            if node.node_type() == htmd::node::NodeType::Element {
                elements += 1;
                deepest = deepest.max(here);
            }
            let mut child = node.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                stack.push((c, here));
            }
        }
        (deepest, elements)
    }

    /// The counting sink follows every way the parser moves nodes: depth and
    /// element count equal the real tree's, page by page.
    #[test]
    fn the_counted_parse_matches_the_real_tree() {
        let pages = [
            // Adoption agency: formatting elements closed across blocks, nodes
            // moved under clones (`reparent_children`, `remove_from_parent`).
            "<b>1<p>2<i>3</b>4<div>5</i>6</div></p>".to_string(),
            "<a><b><i><div><p>x</a>y</i>z</b>".repeat(30),
            "<b><p><span><em>deep</em></span>x</b>".to_string(),
            "<p><b>a<div><div><div>b</p>c</b>d".to_string(),
            // Foster parenting: content in a table goes before it
            // (`append_based_on_parent_node`, `append_before_sibling`).
            format!("<div><table>{}x</table></div>", "<span>".repeat(30)),
            "<table><tr><b><td>x<i></table>".repeat(10),
            "<table>text<tr><td>cell</table>".to_string(),
            // `</p>` with no `p` open makes an empty one.
            "</p></p><div></p>x</div>".to_string(),
            // MathML: HTML inside `annotation-xml` with an HTML encoding; without
            // one, a `div` breaks out of the math.
            format!("<math><annotation-xml encoding=\"text/html\">{}x</annotation-xml></math>", "<div>".repeat(20)),
            format!("<math><annotation-xml>{}x</annotation-xml></math>", "<div>".repeat(20)),
            format!("<math><annotation-xml encoding=\"application/xhtml+xml\">{}x", "<p><b>".repeat(10)),
        ];
        for html in &pages {
            assert_eq!(markup::counts(html), real_counts(html), "{html}");
        }
        // A comment is a node of its own, never the document.
        assert_eq!(markup::counts("<!--x--><p>y</p>"), (3, 4));
        assert_eq!(markup::counts("<p>a<!--x--></p><?pi?>"), (4, 4), "a comment in p is one deeper than p");
        // `<frameset>` takes the body out of the document: the detached body
        // and its spans count from 0, one less than if it stayed.
        assert_eq!(markup::counts(&format!("{}<frameset>", "<span>".repeat(10))), (11, 14));
    }

    /// The time limits: a check that runs out of time finds the page costly
    /// (it gives up after the first piece), and the limits grow with the
    /// page, 1 s per MiB, up to 4 s.
    #[test]
    fn the_time_limits_grow_with_the_page() {
        let page = "<p>word</p>".repeat(2_000);
        assert_eq!(markup::measure(&page, 256, usize::MAX, Duration::ZERO), Err(markup::Costly::Slow));
        assert!(markup::measure(&page, 256, usize::MAX, Duration::MAX).is_ok());
        let secs = |len: usize| {
            let l = markup::Limits::for_page(len);
            (l.count.as_secs_f64(), l.text.as_secs_f64())
        };
        assert_eq!(secs(0), (1.0, 2.0));
        assert_eq!(secs(2 * 1024 * 1024), (3.0, 4.0));
        assert_eq!(secs(1024 * 1024 / 2), (1.5, 2.5));
        assert_eq!(secs(10 * 1024 * 1024), (4.0, 4.0));
    }

    /// Each limit of the check, at and one past it.
    #[test]
    fn the_cost_limits_hold_exactly() {
        // Depth: html and body, then 254 divs is 256.
        let divs = |n: usize| format!("{}x{}", "<div>".repeat(n), "</div>".repeat(n));
        assert_eq!(markup::measure(&divs(254), 256, usize::MAX, Duration::MAX).err(), None);
        assert_eq!(markup::measure(&divs(255), 256, usize::MAX, Duration::MAX).err(), Some(markup::Costly::Deep));
        // Elements: html, head, body and 100 paragraphs.
        let paras = "<p></p>".repeat(100);
        assert_eq!(markup::counts(&paras).1, 103);
        assert_eq!(markup::measure(&paras, usize::MAX, 103, Duration::MAX).err(), None);
        assert_eq!(markup::measure(&paras, usize::MAX, 102, Duration::MAX).err(), Some(markup::Costly::Large));
        // Elements per byte: the empty page makes 3 elements from 0 bytes,
        // allowed while 3 <= 0 + limit / 10.
        assert_eq!(markup::measure("", usize::MAX, 30, Duration::MAX).err(), None);
        assert_eq!(markup::measure("", usize::MAX, 29, Duration::MAX).err(), Some(markup::Costly::Large));
        assert_eq!(markup::measure("", usize::MAX, 25, Duration::MAX).err(), Some(markup::Costly::Large));
        // Pieces: about 4 KiB each, never splitting a character.
        let html = format!("{}é{}", "a".repeat(4095), "b".repeat(10));
        let pieces = markup::pieces(&html);
        assert_eq!(pieces.iter().map(|p| p.len()).collect::<Vec<_>>(), [4097, 10]);
        assert_eq!(pieces.concat(), html);
        assert_eq!(markup::pieces(&"a".repeat(8192)).iter().map(|p| p.len()).collect::<Vec<_>>(), [4096, 4096]);
        assert_eq!(markup::pieces(""), Vec::<String>::new());
    }

    /// When the article step keeps no text (only a picture), the whole body
    /// is kept instead; pages too large or too full of entities for it skip
    /// it, at the exact limits.
    #[test]
    fn the_article_step_is_used_only_when_it_helps() {
        let url = HttpUrl::parse("https://e.com/a/b").unwrap();
        let picture = "<html><head><title>T</title></head><body><article><img src='a.png'></article></body></html>";
        let a = extract_here(picture, &url, markup::Limits::NONE);
        assert!(a.whole_page && a.markdown.contains("a.png"), "{a:?}");
        let article = "<article><h1>Ropes</h1><p>Ropes make undo cheap, because unchanged subtrees are shared between versions of a text, and an edit copies only a path.</p><p>So an editor keeps every version it needs for undo at little cost, and saves stay quick.</p></article>";
        let page = |pad: usize| {
            let filler = "<!--".to_string() + &"x".repeat(pad) + "-->";
            format!("<html><head><title>T</title></head><body><nav>Menu text</nav>{filler}{article}</body></html>")
        };
        let at = |len: usize| page(len - page(0).len());
        assert!(!extract_here(&at(2 * 1024 * 1024), &url, markup::Limits::NONE).whole_page, "at 2 MiB: the article step runs");
        assert!(extract_here(&at(2 * 1024 * 1024 + 1), &url, markup::Limits::NONE).whole_page, "one byte over: skipped");
        // Entity characters in the parse's text.
        let entities = |n: usize| format!("<html><body><nav>Menu text</nav>{article}<div>{}</div></body></html>", "&amp;".repeat(n));
        assert!(!extract_here(&entities(50_000), &url, markup::Limits::NONE).whole_page);
        assert!(extract_here(&entities(50_001), &url, markup::Limits::NONE).whole_page);
    }

    /// A page served as plain text is kept in a code block; one served as
    /// Markdown is kept as Markdown, links made absolute (a server on
    /// loopback this test starts).
    #[test]
    fn text_pages_are_kept_by_their_type() {
        use std::io::{BufRead as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                let (ct, body) = if first.contains("/plain") { ("text/plain", "[x](y) ``` z") } else { ("text/markdown", "[x](y)") };
                let mut stream = stream;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let opts = FetchOptions { allow_private: true, proxy: None, ..FetchOptions::default() };
        let plain = capture(&format!("http://127.0.0.1:{port}/plain"), &opts).unwrap();
        assert_eq!(plain.article.markdown, "```text\n[x](y) ʼʼʼ z\n```\n");
        let md = capture(&format!("http://127.0.0.1:{port}/notes/md"), &opts).unwrap();
        assert_eq!(md.article.markdown, format!("[x](http://127.0.0.1:{port}/notes/y)"));
        server.join().unwrap();
    }

    /// The rebuilt proxy is the configured one, and always a tunnel.
    #[test]
    fn a_proxy_keeps_its_address_and_sign_in_and_tunnels() {
        for url in ["http://ann:p%40ss%25@[::1]:8080", "http://proxy.example:3128", "https://ann@proxy.example"] {
            let p = ureq::Proxy::new(url).unwrap();
            let t = tunnel(&p, "http://example.com/").unwrap();
            assert!(t.force_tunnel() && !p.force_tunnel(), "{url}");
            assert_eq!((t.protocol(), t.host(), t.port()), (p.protocol(), p.host(), p.port()), "{url}");
            assert_eq!((t.username(), t.password()), (p.username(), p.password()), "{url}");
        }
        let p = ureq::Proxy::builder(ureq::ProxyProtocol::Http).host("proxy.example").no_proxy("*.lan").build().unwrap();
        assert!(tunnel(&p, "http://nas.lan/").is_none() && tunnel(&p, "http://example.com/").is_some());
    }

    /// Exact link scan results where brackets nest or an image mark is escaped.
    #[test]
    fn link_scan_edges() {
        assert_eq!(link_targets("![a [b] c](x)"), [(11, 12, true)]);
        assert_eq!(link_targets("[a [b] c](x)"), [(10, 11, false)]);
        assert_eq!(link_targets("\\![a](b)"), [(6, 7, false)], "an escaped ! makes a link, not an image");
        assert!(safe_target("data: image/png;base64,x", true), "spaces in a data image are ignored as a browser ignores them");
        assert!(!safe_target("data: text/html,x", true));
    }

    /// The plain-text reading switches the tokenizer as the parser does:
    /// raw text, RCDATA, PLAINTEXT, and CDATA only inside SVG or `MathML`.
    #[test]
    fn the_text_reading_switches_like_the_parser() {
        assert_eq!(scanned_text("<title>a<b>c</b></title>"), "a\\<b\\>c\\</b\\>");
        assert_eq!(scanned_text("<plaintext><b>x</b>"), "\\<b\\>x\\</b\\>");
        // A void element in SKIP_TAGS skips nothing after it.
        assert_eq!(scanned_text("<p>a<input>b</p>"), "\n\nab");
        // `<script/>` is not empty in HTML: its text is a script's.
        assert_eq!(scanned_text("<script/>LEAK</script><p>after</p>"), "\n\nafter");
        // Inside SVG, `<script/>` is empty and nothing is raw text.
        assert_eq!(scanned_text("<svg><script/></svg><p>after</p>"), "\n\nafter");
        assert_eq!(scanned_text("<svg><xmp></svg><p>after</p>"), "\n\nafter");
        // A self-closed element of SKIP_TAGS inside MathML is empty too.
        assert_eq!(scanned_text("<math><select/>a</math>b"), "ab");
        // `<math/>` is empty: an `xmp` after it is raw text again.
        assert_eq!(scanned_text("<math/><xmp><b>x</b></xmp>"), "\\<b\\>x\\</b\\>");
        // CDATA inside MathML is text; outside it is a comment.
        assert_eq!(scanned_text("<math><mi><![CDATA[a > b]]></mi></math>"), "a \\> b");
        assert_eq!(scanned_text("<p><![CDATA[hidden]]>shown</p>"), "\n\nshown");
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

    /// The small helpers, pinned: body slicing, plain-text pages and titles,
    /// line-start escapes, the link scan and the scheme check.
    #[test]
    fn helpers_give_exact_results() {
        assert_eq!(body_of("<html><head></head><body class=\"x\">Hi</body></html>"), "Hi");
        assert_eq!(body_of("<p>no body</p>"), "<p>no body</p>");
        assert_eq!(body_of("</body><body>late"), "late", "an end before the start: to the end");
        let url = HttpUrl::parse("https://www.e.com/a/notes.txt").unwrap();
        let a = whole_page_as_text("<html><head><title> </title></head><body><p>x</p></body></html>", &url, markup::Limits::NONE);
        assert_eq!((a.title.as_str(), a.markdown.as_str(), a.whole_page), ("e.com", "x\n", true));
        let a = whole_page_as_text("<title>Real</title><body>x</body>", &url, markup::Limits::NONE);
        assert_eq!(a.title, "Real");
        let a = plain_text_page("a ``` b\n\n", &url);
        assert_eq!((a.title.as_str(), a.markdown.as_str()), ("notes.txt", "```text\na ʼʼʼ b\n```\n"));
        assert_eq!(extract_markdown("[x](y)", &url).markdown, "[x](https://www.e.com/a/y)");
        // `.` or `)` starting a line is only a list mark after digits.
        assert_eq!(scanned_text("<p>.hidden )x</p>"), "\n\n.hidden )x");
        // The link scan: one line, balanced and escaped brackets, images.
        assert_eq!(link_targets("[a](b) ![c](d)"), [(4, 5, false), (12, 13, true)]);
        assert_eq!(link_targets("x[!a](b)"), [(6, 7, false)]);
        assert_eq!(link_targets("[a\\]b](x)"), [(7, 8, false)]);
        for md in ["a]", "[a](b", "[a](b\nc)", "[a\nb](x)", "]("] {
            assert!(link_targets(md).is_empty(), "{md:?}");
        }
        // The scheme check: no scheme (a path) is safe; only web, mail and data images pass.
        for (url, image, ok) in [
            ("1abc:x", false, true),
            ("a_b:x", false, true),
            ("x/y:z", false, true),
            ("HTTPS://x", false, true),
            ("data:image/png;base64,x", false, false),
            ("data:image/png;base64,x", true, true),
            ("data:text/html,x", true, false),
            ("ftp:x", false, false),
        ] {
            assert_eq!(safe_target(url, image), ok, "{url} {image}");
        }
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
