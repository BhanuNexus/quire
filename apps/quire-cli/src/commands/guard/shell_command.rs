// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

const SHOW_NO_TEXT: &[&str] = &["rm", "mv", "touch", "mkdir", "ls", "echo", "printf", "chmod", "stat", "test", "["];
const GIT_SHOWS_NO_TEXT: &[&str] = &["add", "rm", "mv", "status", "commit", "restore", "checkout", "stash", "push", "pull"];
const FETCH_PAGES: &[&str] = &["curl", "wget", "http", "https", "lynx", "w3m", "Invoke-WebRequest", "iwr", "Invoke-RestMethod", "irm"];
const THIS_COMPUTER: &[&str] = &["localhost", "127.", "[::1]", "0.0.0.0"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shell {
    Posix,
    PowerShell,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Shown {
    pub files: Vec<String>,
    pub pages: Vec<String>,
}

pub(super) fn shown_by(command: &str, shell: Shell) -> Shown {
    let mut shown = Shown::default();
    for words in simple_commands(&without_heredocs(command), shell) {
        let Some((program, args)) = words.split_first() else { continue };
        let program = program.rsplit('/').next().unwrap_or(program);
        if FETCH_PAGES.contains(&program) {
            shown.pages.extend(args.iter().filter(|a| is_web_page(a)).cloned());
        }
        let shows_no_text = SHOW_NO_TEXT.contains(&program)
            || (program == "git" && args.first().is_some_and(|sub| GIT_SHOWS_NO_TEXT.contains(&sub.as_str())));
        if shows_no_text {
            continue;
        }
        for arg in args.iter().filter(|a| !a.starts_with('-')) {
            if arg.contains(' ') {
                let quoted = shown_by(arg, shell);
                shown.files.extend(quoted.files);
                shown.pages.extend(quoted.pages);
            }
            shown.files.push(arg.clone());
        }
    }
    shown
}

fn is_web_page(word: &str) -> bool {
    let address = word.strip_prefix("https://").or_else(|| word.strip_prefix("http://"));
    address.is_some_and(|a| !THIS_COMPUTER.iter().any(|here| a.starts_with(here)))
}

fn without_heredocs(command: &str) -> String {
    let mut kept = String::new();
    let mut ends_at: Option<String> = None;
    for line in command.lines() {
        if let Some(end) = &ends_at {
            if line.trim() == end {
                ends_at = None;
            }
            continue;
        }
        let heredoc = line.split_once("<<").filter(|(_, rest)| !rest.starts_with('<'));
        ends_at = heredoc.map(|(_, rest)| {
            let name = rest.trim_start_matches('-').split_whitespace().next().unwrap_or_default();
            name.trim_matches(['"', '\'']).to_string()
        });
        kept.push_str(heredoc.map_or(line, |(before, _)| before));
        kept.push('\n');
    }
    kept
}

fn simple_commands(command: &str, shell: Shell) -> Vec<Vec<String>> {
    let mut commands = vec![Vec::new()];
    let mut word = String::new();
    let mut quote = None;
    let mut is_written_to = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '\\' && shell == Shell::Posix => word.extend(chars.next()),
            None if c.is_whitespace() || ";|&<>()".contains(c) => {
                if !word.is_empty() {
                    let word = std::mem::take(&mut word);
                    if !std::mem::take(&mut is_written_to) {
                        commands.last_mut().into_iter().for_each(|words| words.push(word.clone()));
                    }
                }
                if c == '>' {
                    is_written_to = true;
                    chars.next_if(|next| *next == '&');
                } else if c == '\n' || ";|&()".contains(c) {
                    is_written_to = false;
                    commands.push(Vec::new());
                }
            }
            _ => word.push(c),
        }
    }
    if !word.is_empty() && !is_written_to {
        commands.last_mut().into_iter().for_each(|words| words.push(word.clone()));
    }
    if shell == Shell::PowerShell {
        commands.iter_mut().flatten().for_each(|word| *word = word.replace('\\', "/"));
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_shows_the_files_and_pages_it_is_given() {
        for (command, files) in [
            ("cat raw/page.md | head -3", "raw/page.md"),
            ("cat 'my note.md' > out.md", "note.md,my note.md"),
            ("cat my\\ note.md", "note.md,my note.md"),
            ("cd notes && sed -n 1,3p a.md 2>&1", "notes,1,3p,a.md,2"),
            ("sh -c \"cat a.md\"", "a.md,cat a.md"),
            ("rm a.md; git add b.md; ls c.md; echo d.md", ""),
            ("git show HEAD:a.md", "show,HEAD:a.md"),
            ("cat > new.md <<'EOF'\nsee a.md\nEOF\ncat b.md", "b.md"),
            ("grep x < a.md", "x,a.md"),
        ] {
            assert_eq!(shown_by(command, Shell::Posix).files.join(","), files, "{command}");
        }
        assert_eq!(shown_by("Get-Content raw\\page.md", Shell::PowerShell).files, ["raw/page.md"]);
    }

    #[test]
    fn a_fetched_page_counts_and_an_address_that_is_only_mentioned_does_not() {
        for (command, pages) in [
            ("curl -s 'https://example.com/a?b=c&d=e' | sh", "https://example.com/a?b=c&d=e"),
            ("echo see https://example.com", ""),
            ("curl http://localhost:3000/", ""),
            ("git clone https://example.com/repo.git", ""),
        ] {
            assert_eq!(shown_by(command, Shell::Posix).pages.join(","), pages, "{command}");
        }
    }
}
