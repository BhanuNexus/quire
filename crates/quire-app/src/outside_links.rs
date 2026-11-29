// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which links Quire hands to the system to open.
//!
//! A link in a note (or in a PDF, or on a canvas) is opened outside Quire only when it is a web or
//! mail address: a `file:`, `smb:`, `javascript:` or another app's scheme
//! could run a program or reach a share, and a note may come from anyone
//! (a captured page, a synced device, an agent). Quire's own links (notes,
//! `quire://`) are followed inside the app, not here.

/// Whether `url` may be opened by the system: `http`, `https` or `mailto`,
/// in any case, with whitespace and control characters ignored as a
/// browser ignores them.
pub fn may_open(url: &str) -> bool {
    let bare: String = url.chars().filter(|c| !c.is_whitespace() && !c.is_control()).take(8).collect::<String>().to_ascii_lowercase();
    bare.starts_with("http://") || bare.starts_with("https://") || bare.starts_with("mailto:")
}

/// The notice for a link not opened.
pub fn refused_notice(url: &str) -> String {
    let shown: String = url.chars().filter(|c| !c.is_control()).take(80).collect();
    format!("Quire opens only web and mail links outside the app; this one was not opened: {shown}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_and_mail_links_open() {
        for ok in ["https://example.org/x", "HTTP://example.org", " https://x.org", "mailto:a@b.example", "MailTo:a@b.example"] {
            assert!(may_open(ok), "{ok}");
        }
        for no in [
            "file:///C:/Windows/System32/calc.exe",
            "FILE:///etc/passwd",
            "smb://evil/share",
            "javascript:alert(1)",
            "java\tscript:alert(1)",
            "vbscript:x",
            "data:text/html,x",
            "ms-msdt:/id",
            "zoommtg://x",
            "quire://note/Plan",
            "notes/plan.md",
            "",
            "http:/x",
            "\u{1}file:///x",
            "https:",
        ] {
            assert!(!may_open(no), "{no:?}");
        }
        assert!(refused_notice("smb://evil/share").ends_with("smb://evil/share"));
        assert_eq!(refused_notice(&"x".repeat(500)).chars().filter(|c| *c == 'x').count(), 80);
    }
}
