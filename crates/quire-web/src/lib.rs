// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

pub mod auth;
mod edit;
mod html;
mod pages;
pub mod paths;
mod render;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use quire_agent::{AgentStore, DeviceInfo, SystemClock};
use quire_mcp::consent::ConsentStore;
use quire_mcp::http::{Mount, Urls};

use crate::auth::{LoginStore, SessionLimits};

pub const MAX_FORM: usize = 8 * 1024 * 1024;
pub const MAX_LOGIN_FORM: usize = 16 * 1024;

pub type UnixMsClock = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Clone)]
pub struct WebConfig {
    pub server: quire_mcp::Server,
    pub read_only: bool,
    pub hide: Vec<String>,
    pub login: LoginStore,
    pub consent: ConsentStore,
    pub limits: SessionLimits,
    pub device: DeviceInfo,
    pub clock: UnixMsClock,
}

impl std::fmt::Debug for WebConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebConfig").field("read_only", &self.read_only).field("hide", &self.hide).finish_non_exhaustive()
    }
}

impl WebConfig {
    pub fn new(server: quire_mcp::Server) -> Result<Self, String> {
        Ok(Self {
            server,
            read_only: false,
            hide: Vec::new(),
            login: LoginStore::default_store().ok_or("no config folder on this system")?,
            consent: ConsentStore::default_store().ok_or("no config folder on this system")?,
            limits: SessionLimits::default(),
            device: quire_app::device::this_device(),
            clock: Arc::new(quire_app::history_ops::now_ms),
        })
    }
}

pub(crate) struct Web {
    pub(crate) cfg: WebConfig,
    pub(crate) guard: paths::Guard,
    pub(crate) urls: Urls,
    origins: Vec<String>,
    pub(crate) secure: bool,
    pub(crate) sessions: Mutex<auth::Sessions>,
    pub(crate) limiter: Mutex<auth::Limiter>,
    pub(crate) writing: Mutex<()>,
    pub(crate) files: Mutex<Option<(i64, Arc<Vec<quire_app::vault::NotePath>>)>>,
    pub(crate) hierarchy: Mutex<Option<(i64, bool)>>,
    pub(crate) hierarchy_page: Mutex<Option<HierarchyPage>>,
}

pub(crate) struct HierarchyPage {
    pub(crate) index_version: u64,
    pub(crate) hidden: Vec<String>,
    pub(crate) html: Arc<String>,
}

pub(crate) struct Req {
    pub(crate) method: Method,
    pub(crate) path: String,
    pub(crate) query: HashMap<String, String>,
    pub(crate) form: HashMap<String, String>,
    pub(crate) headers: HeaderMap,
}

impl Req {
    pub(crate) fn q(&self, k: &str) -> &str {
        self.query.get(k).map_or("", String::as_str)
    }

    pub(crate) fn f(&self, k: &str) -> &str {
        self.form.get(k).map_or("", String::as_str)
    }

    pub(crate) fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|kv| kv.trim().split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_string())
    }
}

pub(crate) struct Res {
    pub(crate) status: StatusCode,
    pub(crate) headers: Vec<(header::HeaderName, String)>,
    pub(crate) body: Vec<u8>,
}

impl Res {
    pub(crate) fn html(status: StatusCode, page: String) -> Self {
        Self { status, headers: vec![(header::CONTENT_TYPE, "text/html; charset=utf-8".into())], body: page.into_bytes() }
    }

    pub(crate) fn json(status: StatusCode, v: &serde_json::Value) -> Self {
        Self { status, headers: vec![(header::CONTENT_TYPE, "application/json".into())], body: v.to_string().into_bytes() }
    }

    pub(crate) fn see_other(to: &str) -> Self {
        Self { status: StatusCode::SEE_OTHER, headers: vec![(header::LOCATION, to.to_string())], body: Vec::new() }
    }

    pub(crate) fn with(mut self, name: header::HeaderName, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

const OWN_CONTENT_ONLY_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; media-src 'self'; connect-src 'self'; \
form-action 'self'; frame-ancestors 'none'; base-uri 'none'; object-src 'self'; frame-src 'self'";

pub fn mount(cfg: WebConfig, urls: &Urls) -> Mount {
    let vault = cfg.server.vault().clone();
    let store = AgentStore::open(&vault, cfg.device.clone(), Arc::new(SystemClock));
    let guard = paths::Guard::new(vault, store, &cfg.hide);
    let mut origins: Vec<String> = urls.hosts.iter().map(|h| format!("http://{h}")).collect();
    origins.extend(urls.origin.clone());
    let web = Arc::new(Web {
        secure: urls.issuer.starts_with("https://"),
        guard,
        urls: urls.clone(),
        origins,
        sessions: Mutex::default(),
        limiter: Mutex::default(),
        writing: Mutex::new(()),
        files: Mutex::new(None),
        hierarchy: Mutex::new(None),
        hierarchy_page: Mutex::new(None),
        cfg,
    });
    let router = axum::Router::new().fallback(dispatch).with_state(web);
    Mount { router, consent_page: Some("/consent".into()) }
}

impl Web {
    pub(crate) fn has_our_origin(&self, h: &HeaderMap) -> bool {
        h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).is_some_and(|o| self.origins.iter().any(|a| a.eq_ignore_ascii_case(o)))
    }

    pub(crate) fn now(&self) -> i64 {
        (self.cfg.clock)()
    }

    fn signed_in(&self, headers: &HeaderMap) -> bool {
        let req = Req { method: Method::GET, path: String::new(), query: HashMap::new(), form: HashMap::new(), headers: headers.clone() };
        req.cookie(self.session_cookie()).is_some_and(|token| {
            let changed = self.cfg.login.changed();
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .check(&token, self.now(), self.cfg.limits, changed)
                .is_some()
        })
    }

    pub(crate) fn session_cookie(&self) -> &'static str {
        if self.secure { "__Host-quire_session" } else { "quire_session" }
    }

    pub(crate) fn cookie(&self, name: &str, value: &str, max_age_s: i64) -> String {
        let secure = if self.secure { "; Secure" } else { "" };
        format!("{name}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_s}{secure}")
    }
}

fn may_send_a_body(web: &Web, uri: &axum::http::Uri, headers: &HeaderMap) -> bool {
    uri.path() == "/login" || web.signed_in(headers)
}

async fn dispatch(State(web): State<Arc<Web>>, request: axum::extract::Request) -> Response {
    let (parts, body) = request.into_parts();
    let (method, uri, headers) = (parts.method, parts.uri, parts.headers);
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
    let host_is_ours = web.urls.hosts.contains(&host);
    if !host_is_ours {
        return finish(Res::html(StatusCode::FORBIDDEN, html::error_page("This address isn't one Quire answers on.")));
    }
    let limit = if uri.path() == "/login" { MAX_LOGIN_FORM } else { MAX_FORM };
    let form = if method == Method::POST && may_send_a_body(&web, &uri, &headers) {
        let declared_length = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
        let may_fit = declared_length.is_none_or(|n| usize::try_from(n).is_ok_and(|n| n <= limit));
        let body = if may_fit { axum::body::to_bytes(body, limit).await.ok() } else { None };
        let Some(body) = body else {
            return finish(Res::html(StatusCode::PAYLOAD_TOO_LARGE, html::error_page("That's too much to send at once.")));
        };
        parse_query(&String::from_utf8_lossy(&body))
    } else {
        HashMap::new()
    };
    let req =
        Req { method, path: percent_decode(uri.path()).unwrap_or_default(), query: uri.query().map_or_default(parse_query), form, headers };
    let w = Arc::clone(&web);
    let res = tokio::task::spawn_blocking(move || pages::handle(&w, &req))
        .await
        .unwrap_or_else(|_| Res::html(StatusCode::INTERNAL_SERVER_ERROR, html::error_page("Something went wrong.")));
    finish(res)
}

fn finish(res: Res) -> Response {
    let mut r = Response::new(Body::from(res.body));
    *r.status_mut() = res.status;
    let h = r.headers_mut();
    let mut has_csp = false;
    let mut has_cache = false;
    for (k, v) in res.headers {
        has_csp |= k == header::CONTENT_SECURITY_POLICY;
        has_cache |= k == header::CACHE_CONTROL;
        if let Ok(v) = HeaderValue::from_str(&v) {
            h.append(k, v);
        }
    }
    if !has_csp {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(OWN_CONTENT_ONLY_CSP));
    }
    if !has_cache {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    r
}

pub(crate) use quire_base::enc::percent_decode_strict as percent_decode;

pub(crate) fn parse_query(s: &str) -> HashMap<String, String> {
    s.split('&')
        .filter(|kv| !kv.is_empty())
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            Some((percent_decode(&k.replace('+', " "))?, percent_decode(&v.replace('+', " "))?))
        })
        .collect()
}

pub(crate) fn url_path(p: &str) -> String {
    p.split('/').map(quire_app::markdown::render::encode_url).collect::<Vec<_>>().join("/")
}

pub(crate) fn encode_query(s: &str) -> String {
    quire_base::enc::percent_encode(s, b"/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_decode_and_encode() {
        assert_eq!(percent_decode("/n/Caf%C3%A9%20notes.md").unwrap(), "/n/Café notes.md");
        assert!(percent_decode("%zz").is_none() && percent_decode("%ff").is_none());
        let q = parse_query("q=a+b%26c&x=&y");
        assert_eq!((q["q"].as_str(), q["x"].as_str(), q["y"].as_str()), ("a b&c", "", ""));
        assert_eq!(url_path("A b/C#d.md"), "A%20b/C%23d.md");
        assert_eq!(encode_query("a b/c&"), "a%20b/c%26");
    }
}
