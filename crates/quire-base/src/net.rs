// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Duration;

use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redirects {
    Refuse,
    Follow(u32),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timeouts {
    pub total: Option<Duration>,
    pub connect: Option<Duration>,
    pub reply: Option<Duration>,
    pub per_read: Option<Duration>,
}

impl Timeouts {
    pub const fn total(d: Duration) -> Self {
        Self { total: Some(d), connect: None, reply: None, per_read: None }
    }
}

pub fn user_agent(purpose: &str) -> String {
    let v = env!("CARGO_PKG_VERSION");
    if purpose.is_empty() { format!("Quire/{v}") } else { format!("Quire/{v} (+{purpose})") }
}

#[expect(clippy::disallowed_methods, reason = "this is the one place that configures an HTTP client")]
pub fn config(purpose: &str, timeouts: Timeouts, redirects: Redirects) -> ConfigBuilder<AgentScope> {
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let max = match redirects {
        Redirects::Refuse => 0,
        Redirects::Follow(n) => n,
    };
    ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent(user_agent(purpose))
        .timeout_global(timeouts.total)
        .timeout_connect(timeouts.connect)
        .timeout_recv_response(timeouts.reply)
        .timeout_per_read(timeouts.per_read)
        .http_status_as_error(false)
        .max_redirects(max)
}

pub fn agent(purpose: &str, timeouts: Timeouts, redirects: Redirects) -> ureq::Agent {
    config(purpose, timeouts, redirects).build().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_client_names_itself_trusts_the_system_and_reads_statuses() {
        let a = agent("models", Timeouts { connect: Some(Duration::from_secs(20)), ..Timeouts::default() }, Redirects::Refuse);
        let c = a.config();
        assert_eq!(user_agent("models"), format!("Quire/{} (+models)", env!("CARGO_PKG_VERSION")));
        assert_eq!(user_agent(""), format!("Quire/{}", env!("CARGO_PKG_VERSION")));
        assert!(!c.http_status_as_error());
        assert_eq!(c.max_redirects(), 0);
        assert_eq!(c.timeouts().connect, Some(Duration::from_secs(20)));
        assert_eq!(c.timeouts().global, None);
        assert!(matches!(c.tls_config().root_certs(), ureq::tls::RootCerts::PlatformVerifier));
        let f = agent("", Timeouts::total(Duration::from_secs(15)), Redirects::Follow(10));
        assert_eq!(f.config().max_redirects(), 10);
        assert_eq!(f.config().timeouts().global, Some(Duration::from_secs(15)));
    }
}
