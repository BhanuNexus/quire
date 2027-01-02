// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{SystemTime, UNIX_EPOCH};

use crossbeam_channel::Receiver;

use crate::workspace::{NoticeLevel, Workspace};

const CHECK_EVERY_SECS: i64 = 24 * 60 * 60;
const GITHUB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    core: (u64, u64, u64),
    pre: Option<String>,
}

impl Version {
    fn parse(s: &str) -> Option<Self> {
        let without_build_metadata = s.trim().trim_start_matches('v').split('+').next()?;
        let (core, pre) = match without_build_metadata.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (without_build_metadata, None),
        };
        let mut it = core.split('.').map(str::parse::<u64>);
        let v = (it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?);
        if it.next().is_some() {
            return None;
        }
        Some(Self { core: v, pre })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        self.core.cmp(&other.core).then_with(|| match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => cmp_pre(a, b),
        })
    }
}

fn cmp_pre(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.split('.'), b.split('.'));
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => p.cmp(q),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (Version::parse(candidate), Version::parse(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

pub fn latest_release_api(repo_url: &str) -> Option<String> {
    let rest = repo_url.trim_end_matches('/').strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(format!("https://api.github.com/repos/{owner}/{repo}/releases/latest"))
}

pub fn parse_latest(json: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("unexpected reply: {e}"))?;
    let tag = v.get("tag_name").and_then(serde_json::Value::as_str).ok_or("reply has no tag_name")?;
    let url = v.get("html_url").and_then(serde_json::Value::as_str).unwrap_or_default();
    if v.get("draft").and_then(serde_json::Value::as_bool) == Some(true)
        || v.get("prerelease").and_then(serde_json::Value::as_bool) == Some(true)
    {
        return Err("latest release is a draft or pre-release".into());
    }
    if Version::parse(tag).is_none() {
        return Err(format!("“{tag}” isn't a version"));
    }
    Ok(Release { version: tag.trim_start_matches('v').to_string(), url: url.to_string() })
}

fn fetch_latest(api_url: &str) -> Result<Release, String> {
    use quire_base::net::{Redirects, Timeouts};
    let agent: ureq::Agent =
        quire_base::net::config("", Timeouts::total(GITHUB_TIMEOUT), Redirects::Follow(10)).http_status_as_error(true).build().into();
    let body = agent
        .get(api_url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("couldn't reach GitHub: {e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("couldn't read the reply: {e}"))?;
    parse_latest(&body)
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[derive(Debug)]
pub struct UpdateState {
    pub api_url: Option<String>,
    rx: Option<Receiver<Result<Release, String>>>,
    manual: bool,
    pub available: Option<Release>,
    pub status: Option<String>,
}

impl Default for UpdateState {
    fn default() -> Self {
        let api_url =
            std::env::var("QUIRE_UPDATE_URL").ok().filter(|u| !u.is_empty()).or_else(|| latest_release_api(env!("CARGO_PKG_REPOSITORY")));
        Self { api_url, rx: None, manual: false, available: None, status: None }
    }
}

impl UpdateState {
    pub const fn checking(&self) -> bool {
        self.rx.is_some()
    }
}

impl Workspace {
    pub fn check_for_updates(&mut self, manual: bool) {
        if self.updates.rx.is_some() {
            return;
        }
        let Some(url) = self.updates.api_url.clone() else {
            self.updates.status = Some("This build doesn't know where its releases are.".into());
            return;
        };
        self.settings.last_update_check = now_secs();
        #[expect(clippy::let_underscore_must_use, reason = "without the time of this check, the next start checks again")]
        let _ = self.settings.save();
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("quire-update-check".into())
            .spawn(move || {
                crate::dropped::unheard(tx.send(fetch_latest(&url)));
            })
            .expect("the system starts a thread");
        self.updates.rx = Some(rx);
        self.updates.manual = manual;
        self.updates.status = Some("Checking…".into());
    }

    pub(crate) fn maybe_check_updates(&mut self) {
        if self.settings.check_updates
            && self.updates.rx.is_none()
            && now_secs().saturating_sub(self.settings.last_update_check) >= CHECK_EVERY_SECS
        {
            self.check_for_updates(false);
        }
    }

    pub(crate) fn poll_updates(&mut self) -> bool {
        let Some(rx) = &self.updates.rx else { return false };
        let Ok(res) = rx.try_recv() else { return false };
        self.updates.rx = None;
        let manual = std::mem::take(&mut self.updates.manual);
        match res {
            Ok(r) if is_newer(&r.version, CURRENT) && (manual || r.version != self.settings.skip_update_version) => {
                self.updates.status = Some(format!("Quire {} is available.", r.version));
                self.notify(NoticeLevel::Info, format!("Quire {} is available. Click the status bar to see what's new.", r.version));
                self.updates.available = Some(r);
            }
            Ok(_) => {
                self.updates.available = None;
                self.updates.status = Some(format!("Quire {CURRENT} is the latest version."));
                if manual {
                    self.notify(NoticeLevel::Info, format!("You're on the latest version ({CURRENT})."));
                }
            }
            Err(e) => {
                self.updates.status = Some(format!("Couldn't check: {e}"));
                if manual {
                    self.notify(NoticeLevel::Warn, format!("Couldn't check for updates: {e}"));
                }
            }
        }
        true
    }

    pub fn skip_update(&mut self) {
        if let Some(r) = self.updates.available.take() {
            self.settings.skip_update_version = r.version;
            self.save_settings();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_order_like_semver() {
        assert!(is_newer("0.4.1", "0.4.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "1.0.0-rc.2"));
        assert!(is_newer("1.0.0-rc.10", "1.0.0-rc.2"));
        assert!(is_newer("1.0.0-rc.1", "1.0.0-beta"));
        assert!(!is_newer("0.4.0", "0.4.0"));
        assert!(!is_newer("0.4.0+build.7", "0.4.0"));
        assert!(!is_newer("0.3.9", "0.4.0"));
        assert!(!is_newer("nightly", "0.4.0"));
        assert!(!is_newer("1.2", "0.4.0"));
        assert!(!is_newer("1.2.3.4", "0.4.0"));
    }

    #[test]
    fn api_url_and_reply() {
        assert_eq!(
            latest_release_api("https://github.com/BhanuNexus/quire").as_deref(),
            Some("https://api.github.com/repos/BhanuNexus/quire/releases/latest")
        );
        assert_eq!(latest_release_api("https://gitlab.com/a/b"), None);
        assert_eq!(latest_release_api("https://github.com/a"), None);
        let r = parse_latest(
            r#"{"tag_name":"v0.4.1","html_url":"https://github.com/x/y/releases/tag/v0.4.1","draft":false,"prerelease":false}"#,
        )
        .unwrap();
        assert_eq!(r, Release { version: "0.4.1".into(), url: "https://github.com/x/y/releases/tag/v0.4.1".into() });
        assert!(parse_latest(r#"{"tag_name":"v0.5.0-rc.1","prerelease":true}"#).is_err());
        assert!(parse_latest(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_latest("<html>").is_err());
    }

    fn serve_once(body: &'static str) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/repos/x/y/releases/latest", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            while r.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("a String takes any text");
        });
        url
    }

    fn wait(w: &mut Workspace) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !w.poll_updates() {
            assert!(std::time::Instant::now() < deadline, "update check timed out");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn finds_and_skips_a_newer_release() {
        let mut w = Workspace::new(crate::Settings { check_updates: true, ..Default::default() });
        w.settings.last_update_check = 0;
        w.updates.api_url =
            Some(serve_once(r#"{"tag_name":"v99.0.0","html_url":"https://example.invalid/r","draft":false,"prerelease":false}"#));
        w.maybe_check_updates();
        assert!(w.updates.checking());
        wait(&mut w);
        assert_eq!(w.updates.available.as_ref().map(|r| r.version.as_str()), Some("99.0.0"));
        assert!(w.settings.last_update_check > 0);
        w.maybe_check_updates();
        assert!(!w.updates.checking(), "not due again for a day");

        w.skip_update();
        assert!(w.updates.available.is_none());
        w.updates.api_url =
            Some(serve_once(r#"{"tag_name":"v99.0.0","html_url":"https://example.invalid/r","draft":false,"prerelease":false}"#));
        w.check_for_updates(false);
        wait(&mut w);
        assert!(w.updates.available.is_none(), "a skipped version stays hidden");
    }

    #[test]
    fn manual_check_reports_up_to_date_and_off_means_off() {
        let mut w = Workspace::new(crate::Settings::default());
        w.settings.last_update_check = 0;
        w.maybe_check_updates();
        assert!(!w.updates.checking(), "automatic checks are off by default");
        w.updates.api_url =
            Some(serve_once(r#"{"tag_name":"v0.0.1","html_url":"https://example.invalid/r","draft":false,"prerelease":false}"#));
        w.check_for_updates(true);
        wait(&mut w);
        assert!(w.updates.available.is_none());
        assert!(w.updates.status.as_deref().unwrap_or_default().contains("latest version"));
        assert!(w.notices.iter().any(|n| n.text.contains("latest version")));
    }
}
