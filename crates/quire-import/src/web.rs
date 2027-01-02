// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::io::Read as _;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

mod markup;
mod safe_links;

#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub allow_private: bool,
    pub max_page_bytes: u64,
    pub max_image_bytes: u64,
    pub max_images: usize,
    pub max_redirects: u32,
    pub timeout: Duration,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebError {
    BadUrl(String),
    Blocked(String),
    TooLarge(u64),
    TooManyRedirects,
    Status(u16),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpUrl {
    pub https: bool,
    pub host: String,
    pub port: u16,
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

    pub fn site(&self) -> String {
        self.host.trim_start_matches("www.").to_string()
    }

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

pub fn is_forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let this_network = o[0] == 0;
            let carrier_grade_nat = o[0] == 100 && (o[1] & 0xc0) == 64;
            let protocol_assignments = o[0] == 192 && o[1] == 0 && o[2] == 0;
            let benchmarking = o[0] == 198 && (o[1] & 0xfe) == 18;
            let reserved = o[0] >= 240;
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || this_network
                || carrier_grade_nat
                || protocol_assignments
                || benchmarking
                || reserved
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden(IpAddr::V4(v4));
            }
            let unique_local = (seg[0] & 0xfe00) == 0xfc00;
            let link_local = (seg[0] & 0xffc0) == 0xfe80;
            let site_local = (seg[0] & 0xffc0) == 0xfec0;
            let ipv4_compatible = seg[..6] == [0; 6];
            let nat64 = seg[0] == 0x64 && seg[1] == 0xff9b;
            let six_to_four = seg[0] == 0x2002;
            let embeds_an_ipv4_address = ipv4_compatible || nat64 || six_to_four;
            let documentation = seg[0] == 0x2001 && seg[1] == 0x0db8;
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || unique_local
                || link_local
                || site_local
                || embeds_an_ipv4_address
                || documentation
        }
    }
}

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

#[derive(Debug)]
struct GuardResolver {
    allow_private: bool,
    exempt_proxy: Option<(String, u16)>,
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
        let is_proxy = self.exempt_proxy.as_ref().is_some_and(|(h, p)| uri.host().is_some_and(|u| bare_host(u) == *h) && port == *p);
        if !self.allow_private && !is_proxy && addrs.iter().any(|a| is_forbidden(a.ip())) {
            return Err(ureq::Error::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "blocked private address")));
        }
        Ok(addrs)
    }
}

#[derive(Debug, Clone)]
pub struct Fetched {
    pub url: HttpUrl,
    pub content_type: String,
    pub cache_control: String,
    pub bytes: Vec<u8>,
}

fn tunnel_unless_exempt(p: &ureq::Proxy, url: &str) -> Option<ureq::Proxy> {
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
    let proxy = if direct { None } else { opts.proxy.as_deref().map_or_else(ureq::Proxy::try_from_env, |p| ureq::Proxy::new(p).ok()) };
    let proxy = proxy.and_then(|p| tunnel_unless_exempt(&p, url));
    let exempt_proxy = proxy.as_ref().map(|p| (bare_host(p.host()), p.port()));
    let config = quire_base::net::config("capture", quire_base::net::Timeouts::total(timeout), quire_base::net::Redirects::Refuse)
        .proxy(proxy)
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        GuardResolver { allow_private: opts.allow_private, exempt_proxy },
    )
}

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

const META_CHARSET_WITHIN: usize = 4096;

fn meta_charset(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(META_CHARSET_WITHIN)]).to_lowercase();
    let i = head.find("charset=")?;
    let rest = head[i + 8..].trim_start_matches(['"', '\'']);
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Article {
    pub title: String,
    pub byline: Option<String>,
    pub published: Option<String>,
    pub site_name: Option<String>,
    pub markdown: String,
    pub whole_page: bool,
}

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
        .scripting_enabled(false)
        .build()
}

const MAX_NESTING: usize = 256;

fn to_markdown(html: &str) -> String {
    let conv = converter();
    let Ok(tree) = conv.html_to_tree(html) else { return String::new() };
    if nesting(&tree) <= MAX_NESTING { conv.convert(&tree).unwrap_or_default() } else { plain_text(&tree) }
}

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

fn push_children<'a>(stack: &mut Vec<htmd::node::Node<'a>>, node: &htmd::node::Node<'a>) {
    let mut child = node.last_child();
    while let Some(c) = child {
        child = c.prev_sibling();
        stack.push(c);
    }
}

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

const PLAIN_TEXT_BLOCKS: [&str; 22] = [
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

fn open_tag(out: &mut String, tag: &str) {
    if PLAIN_TEXT_BLOCKS.contains(&tag) {
        out.push_str("\n\n");
    } else if matches!(tag, "td" | "th") && !out.is_empty() && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
}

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

const MAX_ELEMENTS: usize = 200_000;

#[cfg(test)]
fn scanned_text(html: &str) -> String {
    markup::text(html, Duration::MAX).0
}

const NOT_ALL_READ: &str = "(The rest of this page wasn't captured: it took too long to read.)";

const EXTRACT_STACK_BYTES: usize = 8 * 1024 * 1024;

const MAX_EXTRACT_TIME: Duration = Duration::from_secs(10);

const MAX_READABILITY_BYTES: usize = 2 * 1024 * 1024;

const MAX_READABILITY_ENTITIES: usize = 50_000;

const MAX_ABANDONED_WORKERS: usize = 2;

static ABANDONED_WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn extract(html: &str, url: &HttpUrl) -> Article {
    extract_within(html, url, MAX_EXTRACT_TIME, markup::Limits::for_page(html.len()), extract_here, &ABANDONED_WORKERS)
}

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
    if abandoned.load(Ordering::SeqCst) >= MAX_ABANDONED_WORKERS {
        return whole_page_as_text(html, url, limits);
    }
    let state = std::sync::Arc::new(AtomicU8::new(RUNNING));
    let (tx, rx) = std::sync::mpsc::channel();
    let (page, at, seen) = (html.to_string(), url.clone(), std::sync::Arc::clone(&state));
    let spawned = std::thread::Builder::new().name("quire-web-extract".into()).stack_size(EXTRACT_STACK_BYTES).spawn(move || {
        struct DoneEvenOnPanic(std::sync::Arc<AtomicU8>, &'static std::sync::atomic::AtomicUsize);
        impl Drop for DoneEvenOnPanic {
            fn drop(&mut self) {
                if self.0.swap(DONE, Ordering::SeqCst) == GIVEN_UP {
                    self.1.fetch_sub(1, Ordering::SeqCst);
                }
            }
        }
        let _done = DoneEvenOnPanic(seen, abandoned);
        tx.send(work(&page, &at, limits)).ok()
    });
    if spawned.is_err() {
        return whole_page_as_text(html, url, limits);
    }
    if let Ok(a) = rx.recv_timeout(limit) {
        return a;
    }
    abandoned.fetch_add(1, Ordering::SeqCst);
    let finished_meanwhile = state.compare_exchange(RUNNING, GIVEN_UP, Ordering::SeqCst, Ordering::SeqCst).is_err();
    if finished_meanwhile {
        abandoned.fetch_sub(1, Ordering::SeqCst);
    }
    whole_page_as_text(html, url, limits)
}

fn body_of(html: &str) -> &str {
    html.find("<body")
        .and_then(|i| html[i..].find('>').map(|j| i + j + 1))
        .map_or(html, |start| &html[start..html.rfind("</body>").filter(|&e| e >= start).unwrap_or(html.len())])
}

fn whole_page_as_text(html: &str, url: &HttpUrl, limits: markup::Limits) -> Article {
    plain_page(html, url, markup::text(body_of(html), limits.text))
}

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

fn extract_here(html: &str, url: &HttpUrl, limits: markup::Limits) -> Article {
    let Ok(entities) = markup::measure(html, MAX_NESTING, MAX_ELEMENTS, limits.count) else {
        return whole_page_as_text(html, url, limits);
    };
    let page_url = url.as_string();
    let readability_is_quick = html.len() <= MAX_READABILITY_BYTES && entities <= MAX_READABILITY_ENTITIES;
    let parsed = if readability_is_quick {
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

fn escaped(b: &[u8], i: usize) -> bool {
    b[..i].iter().rev().take_while(|&&c| c == b'\\').count() % 2 == 1
}

const MAX_LINK_TEXT_BYTES: usize = 4096;

fn link_open(b: &[u8], close: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut j = close;
    let floor = close.saturating_sub(MAX_LINK_TEXT_BYTES);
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

fn target_url(t: &str) -> &str {
    let t = t.trim();
    if let Some(r) = t.strip_prefix('<') {
        return r.split('>').next().unwrap_or(r);
    }
    t.split_whitespace().next().unwrap_or(t)
}

const DATA_IMAGE: &str = "data:image/";

fn safe_target(url: &str, image: bool) -> bool {
    let where_a_scheme_would_be: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .take_while(|c| !matches!(c, '/' | '?' | '#'))
        .collect::<String>()
        .to_ascii_lowercase();
    let Some((scheme, _)) = where_a_scheme_would_be.split_once(':') else { return true };
    let relative_path_with_a_colon = !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if relative_path_with_a_colon {
        return true;
    }
    match scheme {
        "http" | "https" | "mailto" => true,
        "data" => {
            image && {
                let bare: String = url.chars().filter(|c| !c.is_whitespace() && !c.is_control()).take(DATA_IMAGE.len()).collect();
                bare.eq_ignore_ascii_case(DATA_IMAGE)
            }
        }
        _ => false,
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub src: String,
    pub bytes: Vec<u8>,
    pub ext: &'static str,
    pub sha256: String,
    pub name: String,
}

const MAX_IMAGE_SIDE: u32 = 16_384;
const MAX_IMAGE_MEMORY: u64 = 128 * 1024 * 1024;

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
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_IMAGE_MEMORY);
    reader.limits(limits);
    reader.decode().is_ok().then_some(ext)
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_lowercase().contains("<svg")
}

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

#[derive(Debug, Clone)]
pub struct Captured {
    pub url: HttpUrl,
    pub article: Article,
    pub images: Vec<Image>,
    pub warnings: Vec<String>,
}

fn plain_text_page(text: &str, url: &HttpUrl) -> Article {
    let mut a = extract_markdown("", url);
    a.markdown = format!("```text\n{}\n```\n", text.trim_end().replace("```", "ʼʼʼ"));
    a
}

pub fn extract_markdown(text: &str, url: &HttpUrl) -> Article {
    let title = url.rest.rsplit('/').find(|s| !s.is_empty()).map_or_else(|| url.site(), str::to_string);
    Article { title, byline: None, published: None, site_name: None, markdown: absolutize(text, url), whole_page: true }
}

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
        article.markdown = extract_within(part, &url, MAX_EXTRACT_TIME, limits, selection_here, &ABANDONED_WORKERS).markdown;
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

    #[test]
    fn plain_text_keeps_the_spacing_of_the_page() {
        let text = |html: &str| plain_text(&converter().html_to_tree(html).expect("parses"));
        assert_eq!(text("<b>a</b><i>b</i>"), "ab", "adjacent text nodes stay joined");
        assert_eq!(text("<b>a</b> b"), "a b", "space at the start of a node");
        assert_eq!(text("<b>a </b><i>b</i>"), "a b", "space at the end of a node");
        assert_eq!(text("<b>a </b> <i> b</i>"), "a b", "space on both sides is still one");
        assert_eq!(text("<b>a</b>   <i>b</i>"), "a b", "a node of white space only");
        assert_eq!(text("one  two\n three"), "one two three", "white space inside a node");
        assert_eq!(text("<b>end </b>"), "end ", "a single trailing space is kept");
        assert_eq!(text("<p>x</p><p> y</p>"), "\n\nx\n\ny", "space after a block boundary is dropped");
        assert_eq!(text("<b>*a* [b]</b>"), "\\*a\\* \\[b\\]");
    }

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
        let html = format!("{}**{}", "<div>".repeat(MAX_NESTING - 3), "</div>".repeat(MAX_NESTING - 3));
        assert_eq!(to_markdown(&format!("<p><b>bold</b></p>{html}")).trim(), "**bold**\n\n\\*\\*", "up to the limit, the converter runs");
    }

    fn page(body: &str) -> Article {
        extract(&format!("<html><head><title>T</title></head><body>{body}</body></html>"), &HttpUrl::parse("https://e.com/a/b").unwrap())
    }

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
        let md = "a [click](\u{1}javascript:alert(1)) b";
        assert_eq!(absolutize(md, &base), md, "a control character in a target makes no link to a Markdown parser");
        assert_eq!(absolutize("![p](data:image/png;base64,iVBOR)", &base), "![p](data:image/png;base64,iVBOR)");
        assert_eq!(absolutize("[mail](mailto:a@b.example) [rel](c/d:e)", &base), "[mail](mailto:a@b.example) [rel](https://e.com/a/c/d:e)");
        assert_eq!(
            absolutize("<javascript:alert(1)> <JavaScript:x> <https://x.org/>", &base),
            "\\<javascript:alert(1)> \\<JavaScript:x> <https://x.org/>"
        );
        assert_eq!(absolutize("\\<javascript:x>", &base), "\\<javascript:x>", "already text");
        assert_eq!(absolutize("[p](data:image/png;base64,iVBOR)", &base), "p", "a link to data: is dropped, even an image's");
        assert_eq!(
            absolutize("[![p](x.png)](javascript:go())", &base),
            "![p](https://e.com/a/x.png)",
            "an image inside a dropped link stays"
        );
        assert_eq!(absolutize("[ok](/x) [js](javascript:x) [also](y)", &base), "[ok](https://e.com/x) js [also](https://e.com/a/y)");
        let a = page(
            "<p>Read <a href=\"javascript:alert(1)\">this</a>, <a href=\" JavaScript:alert(2)\">that</a>, \
             <a href=\"&#1;javascript:alert(3)\">more</a>, <a href=\"vbscript:x\">old</a> and \
             <a href=\"data:text/html,&lt;script&gt;\">data</a>, or <a href=\"/ok\">fine</a>.</p>\
             <p><img src=\"javascript:alert(4)\" alt=\"pic\"></p>",
        );
        for (s, e, _) in link_targets(&a.markdown) {
            assert!(target_url(&a.markdown[s..e]).starts_with("https://e.com/"), "{}", a.markdown);
        }
        let md = a.markdown.to_lowercase();
        assert!(!md.contains("(javascript:") && !md.contains("vbscript:") && !md.contains("data:"), "{}", a.markdown);
        for word in ["this", "that", "more", "old", "data", "[fine](https://e.com/ok)"] {
            assert!(a.markdown.contains(word), "{word}: {}", a.markdown);
        }
    }

    #[test]
    fn escaped_brackets_are_not_links() {
        let base = HttpUrl::parse("https://e.com/a/b").unwrap();
        for md in ["\\[text\\](x)", "\\[text](x)", "[a\\](x)", "\\[t\\](javascript:x)"] {
            assert_eq!(absolutize(md, &base), md);
            assert!(link_targets(md).is_empty(), "{md}");
        }
        assert_eq!(absolutize("\\\\[t](x)", &base), "\\\\[t](https://e.com/a/x)", "an escaped backslash, then a link");
        let a = page("<p>Write [text](x) for a link.</p>");
        assert!(a.markdown.contains("\\[text\\](x)"), "{}", a.markdown);
    }

    #[test]
    fn the_cost_check_measures_the_parse() {
        let deep = |html: &str, limit: usize| markup::costly(html, limit, usize::MAX) == Some(markup::Costly::Deep);
        let divs = |n: usize| format!("{}x{}", "<div>".repeat(n), "</div>".repeat(n));
        assert!(!deep(&divs(254), 256));
        assert!(deep(&divs(255), 256));
        assert!(deep(&divs(10_000), 256));
        let flat = format!("{}{}", "<p>a</p><br><img src=x><hr/><!-- <div><div> -->".repeat(5_000), "<div>");
        assert!(!deep(&flat, 3), "void elements and comments do not nest");
        let script = format!("<script>{}</script><div>", "<div>".repeat(500));
        assert!(!deep(&script, 3), "a script's text does not nest");
        assert!(deep("<div><DIV><section>", 4), "any case");
        let unclosed = "<p>a<p>b<ul><li>c<li>d</ul><dl><dt>e<dd>f<dt>g</dl><table><tr><td>h<td>i<tr><td>j</table>".repeat(500);
        assert!(!deep(&unclosed, 8), "unclosed");
        assert!(deep(&"<div/>".repeat(300), 256), "`<div/>` is not empty in HTML");
        assert!(!deep(&"<svg/>".repeat(300), 256), "`<svg/>` is empty");
        assert!(deep("<table><td>", 5), "html, body, table, the implied tbody and tr, td");
        assert!(!deep("<table><td>", 6));
        assert!(deep(&format!("<noscript>{}", "<div>".repeat(1_000)), 256), "with scripting off, noscript holds elements");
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
        for _ in 0..MAX_ABANDONED_WORKERS {
            assert!(extract_within(html, &url, Duration::ZERO, markup::Limits::NONE, slow, &GIVEN_UP).markdown.contains("Page text."));
        }
        assert_eq!(GIVEN_UP.load(std::sync::atomic::Ordering::SeqCst), MAX_ABANDONED_WORKERS);
        let t = Instant::now();
        let a = extract_within(html, &url, Duration::from_mins(1), markup::Limits::NONE, fast, &GIVEN_UP);
        assert!(t.elapsed() < Duration::from_millis(500) && a.markdown.contains("Page text."), "{a:?}");
        let t = Instant::now();
        while GIVEN_UP.load(std::sync::atomic::Ordering::SeqCst) > 0 && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(extract_within(html, &url, Duration::from_mins(1), markup::Limits::NONE, fast, &GIVEN_UP).markdown, "from the worker");
    }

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
        assert_eq!(
            markup::measure("<p a='x&amp;y\"'>a&amp;b&lt;c&nbsp;d\u{a0}e</p>", 256, 1_000, Duration::MAX),
            Ok(6),
            "characters a serialiser writes back as entities"
        );
    }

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

    #[test]
    fn the_counted_parse_matches_the_real_tree() {
        let adoption_agency = [
            "<b>1<p>2<i>3</b>4<div>5</i>6</div></p>".to_string(),
            "<a><b><i><div><p>x</a>y</i>z</b>".repeat(30),
            "<b><p><span><em>deep</em></span>x</b>".to_string(),
            "<p><b>a<div><div><div>b</p>c</b>d".to_string(),
        ];
        let foster_parenting = [
            format!("<div><table>{}x</table></div>", "<span>".repeat(30)),
            "<table><tr><b><td>x<i></table>".repeat(10),
            "<table>text<tr><td>cell</table>".to_string(),
        ];
        let end_tag_that_makes_an_element = ["</p></p><div></p>x</div>".to_string()];
        let html_inside_mathml_only_with_an_html_encoding = [
            format!("<math><annotation-xml encoding=\"text/html\">{}x</annotation-xml></math>", "<div>".repeat(20)),
            format!("<math><annotation-xml>{}x</annotation-xml></math>", "<div>".repeat(20)),
            format!("<math><annotation-xml encoding=\"application/xhtml+xml\">{}x", "<p><b>".repeat(10)),
        ];
        let pages =
            [adoption_agency.as_slice(), &foster_parenting, &end_tag_that_makes_an_element, &html_inside_mathml_only_with_an_html_encoding];
        for html in pages.concat() {
            assert_eq!(markup::counts(&html), real_counts(&html), "{html}");
        }
        assert_eq!(markup::counts("<!--x--><p>y</p>"), (3, 4), "a comment is a node of its own, never the document");
        assert_eq!(markup::counts("<p>a<!--x--></p><?pi?>"), (4, 4), "a comment in p is one deeper than p");
        assert_eq!(
            markup::counts(&format!("{}<frameset>", "<span>".repeat(10))),
            (11, 14),
            "`<frameset>` detaches the body, whose depth then counts from 0"
        );
    }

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

    #[test]
    fn the_cost_limits_hold_exactly() {
        let divs = |n: usize| format!("{}x{}", "<div>".repeat(n), "</div>".repeat(n));
        assert_eq!(markup::measure(&divs(254), 256, usize::MAX, Duration::MAX).err(), None, "html, body and 254 divs");
        assert_eq!(markup::measure(&divs(255), 256, usize::MAX, Duration::MAX).err(), Some(markup::Costly::Deep));
        let paras = "<p></p>".repeat(100);
        assert_eq!(markup::counts(&paras).1, 103, "html, head, body and 100 paragraphs");
        assert_eq!(markup::measure(&paras, usize::MAX, 103, Duration::MAX).err(), None);
        assert_eq!(markup::measure(&paras, usize::MAX, 102, Duration::MAX).err(), Some(markup::Costly::Large));
        assert_eq!(
            markup::measure("", usize::MAX, 30, Duration::MAX).err(),
            None,
            "3 elements from 0 bytes are allowed while 3 <= limit / 10"
        );
        assert_eq!(markup::measure("", usize::MAX, 29, Duration::MAX).err(), Some(markup::Costly::Large));
        assert_eq!(markup::measure("", usize::MAX, 25, Duration::MAX).err(), Some(markup::Costly::Large));
        let html = format!("{}é{}", "a".repeat(4095), "b".repeat(10));
        let pieces = markup::pieces(&html);
        assert_eq!(pieces.iter().map(|p| p.len()).collect::<Vec<_>>(), [4097, 10], "a piece never splits a character");
        assert_eq!(pieces.concat(), html);
        assert_eq!(markup::pieces(&"a".repeat(8192)).iter().map(|p| p.len()).collect::<Vec<_>>(), [4096, 4096]);
        assert_eq!(markup::pieces(""), Vec::<String>::new());
    }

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
        let entities = |n: usize| format!("<html><body><nav>Menu text</nav>{article}<div>{}</div></body></html>", "&amp;".repeat(n));
        assert!(!extract_here(&entities(50_000), &url, markup::Limits::NONE).whole_page);
        assert!(extract_here(&entities(50_001), &url, markup::Limits::NONE).whole_page);
    }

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

    #[test]
    fn a_proxy_keeps_its_address_and_sign_in_and_tunnels() {
        for url in ["http://ann:p%40ss%25@[::1]:8080", "http://proxy.example:3128", "https://ann@proxy.example"] {
            let p = ureq::Proxy::new(url).unwrap();
            let t = tunnel_unless_exempt(&p, "http://example.com/").unwrap();
            assert!(t.force_tunnel() && !p.force_tunnel(), "{url}");
            assert_eq!((t.protocol(), t.host(), t.port()), (p.protocol(), p.host(), p.port()), "{url}");
            assert_eq!((t.username(), t.password()), (p.username(), p.password()), "{url}");
        }
        let p = ureq::Proxy::builder(ureq::ProxyProtocol::Http).host("proxy.example").no_proxy("*.lan").build().unwrap();
        assert!(tunnel_unless_exempt(&p, "http://nas.lan/").is_none() && tunnel_unless_exempt(&p, "http://example.com/").is_some());
    }

    #[test]
    fn link_scan_edges() {
        assert_eq!(link_targets("![a [b] c](x)"), [(11, 12, true)]);
        assert_eq!(link_targets("[a [b] c](x)"), [(10, 11, false)]);
        assert_eq!(link_targets("\\![a](b)"), [(6, 7, false)], "an escaped ! makes a link, not an image");
        assert!(safe_target("data: image/png;base64,x", true), "spaces in a data image are ignored as a browser ignores them");
        assert!(!safe_target("data: text/html,x", true));
    }

    #[test]
    fn the_text_reading_switches_like_the_parser() {
        assert_eq!(scanned_text("<title>a<b>c</b></title>"), "a\\<b\\>c\\</b\\>");
        assert_eq!(scanned_text("<plaintext><b>x</b>"), "\\<b\\>x\\</b\\>");
        assert_eq!(scanned_text("<p>a<input>b</p>"), "\n\nab", "a void element skips nothing after it");
        assert_eq!(scanned_text("<script/>LEAK</script><p>after</p>"), "\n\nafter", "`<script/>` is not empty in HTML");
        assert_eq!(scanned_text("<svg><script/></svg><p>after</p>"), "\n\nafter", "inside SVG `<script/>` is empty");
        assert_eq!(scanned_text("<svg><xmp></svg><p>after</p>"), "\n\nafter", "nothing is raw text inside SVG");
        assert_eq!(scanned_text("<math><select/>a</math>b"), "ab", "a self-closed element is empty inside MathML");
        assert_eq!(scanned_text("<math/><xmp><b>x</b></xmp>"), "\\<b\\>x\\</b\\>", "`<math/>` is empty, so xmp is raw text again");
        assert_eq!(scanned_text("<math><mi><![CDATA[a > b]]></mi></math>"), "a \\> b", "CDATA is text inside MathML");
        assert_eq!(scanned_text("<p><![CDATA[hidden]]>shown</p>"), "\n\nshown", "CDATA is a comment outside SVG and MathML");
    }

    #[test]
    fn deeply_nested_pages_skip_the_article_step() {
        let article = "<article><h1>Ropes</h1><p>Ropes make undo cheap. ".repeat(3) + "</p></article>";
        let shallow = page(&format!("<div><nav>menu</nav>{article}</div>"));
        assert!(!shallow.whole_page && shallow.markdown.contains("undo cheap"), "{shallow:?}");
        let n = 10_000;
        let t = Instant::now();
        let deep = page(&format!("{}{article}{}", "<div>".repeat(n), "</div>".repeat(n)));
        assert!(deep.whole_page && deep.markdown.contains("undo cheap"), "{deep:?}");
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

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
        assert_eq!(scanned_text("<p>.hidden )x</p>"), "\n\n.hidden )x", "`.` and `)` are list marks only after digits");
        assert_eq!(link_targets("[a](b) ![c](d)"), [(4, 5, false), (12, 13, true)]);
        assert_eq!(link_targets("x[!a](b)"), [(6, 7, false)]);
        assert_eq!(link_targets("[a\\]b](x)"), [(7, 8, false)]);
        for md in ["a]", "[a](b", "[a](b\nc)", "[a\nb](x)", "]("] {
            assert!(link_targets(md).is_empty(), "{md:?}");
        }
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
