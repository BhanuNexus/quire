// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

const LONGEST_URL_IN_A_NOTICE: usize = 80;

pub fn openable(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https" | "mailto").then(|| parsed.to_string())
}

pub fn file_url(path: &std::path::Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
}

pub fn refused_notice(url: &str) -> String {
    let shown: String = url.chars().filter(|c| !c.is_control()).take(LONGEST_URL_IN_A_NOTICE).collect();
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
            "ht\u{a0}tps://x.org",
            "https\u{a0}://x.org",
        ] {
            assert_eq!(openable(no), None, "the opener could take {no:?} for a program, a share or a path");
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
