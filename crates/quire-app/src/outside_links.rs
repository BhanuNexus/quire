// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which links Quire hands to the system to open.
//!
//! A link in a note (or in a PDF, or on a canvas) is opened outside Quire only when it is a web or
//! mail address: a `file:`, `smb:`, `javascript:` or another app's scheme
//! could run a program or reach a share, and a note may come from anyone
//! (a captured page, a synced device, an agent). Quire's own links (notes,
//! `quire://`) are followed inside the app, not here.

/// `url` as the system should be given it, if it may be opened there.
///
/// It must parse as a URL (as the opener parses it) whose scheme is `http`,
/// `https` or `mailto`. The parsed form is what goes out, so the opener
/// can't read the text another way (a URL that doesn't parse would be
/// taken for a file path).
pub fn openable(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https" | "mailto").then(|| parsed.to_string())
}

/// A `file:` URL for a file or folder Quire itself opens: the path
/// percent-encoded (a `#` or `?` in a name stays part of it). `None` for a
/// path that isn't absolute.
pub fn file_url(path: &std::path::Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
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
        for (url, out) in [
            ("https://example.org/x", "https://example.org/x"),
            ("HTTP://Example.org", "http://example.org/"),
            (" https://x.org", "https://x.org/"),
            ("mailto:a@b.example", "mailto:a@b.example"),
            ("MailTo:a@b.example", "mailto:a@b.example"),
        ] {
            assert_eq!(openable(url).as_deref(), Some(out), "{url}");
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
            "\u{1}file:///x",
            "https:",
            // Not a URL to a parser: the opener would take it for a path.
            "ht\u{a0}tps://x.org",
            "https\u{a0}://x.org",
        ] {
            assert_eq!(openable(no), None, "{no:?}");
        }
        assert!(refused_notice("smb://evil/share").ends_with("smb://evil/share"));
        assert_eq!(refused_notice(&"x".repeat(500)).chars().filter(|c| *c == 'x').count(), 80);
    }

    #[test]
    fn own_files_are_encoded() {
        let root = if cfg!(windows) { "C:\\Vault" } else { "/vault" };
        let p = std::path::Path::new(root).join("a#b c?.pdf");
        let url = file_url(&p).expect("absolute");
        assert!(url.starts_with("file:///") && url.ends_with("a%23b%20c%3F.pdf"), "{url}");
        assert_eq!(file_url(std::path::Path::new("relative/x")), None);
    }
}
