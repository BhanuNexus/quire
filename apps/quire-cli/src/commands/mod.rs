// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod agent;
mod ai;
mod bench;
mod cache;
mod capture;
mod claims;
mod clipper;
#[cfg(feature = "eval")]
mod eval;
mod format;
mod guard;
mod import;
mod links;
mod lint;
mod lock;
mod mcp;
mod notes;
mod prefs;
mod remind;
mod scope_check;
mod search;
mod serve;
mod sync;
mod tasks;

pub(crate) use clipper::answer_browser;
use std::path::PathBuf;
use std::time::Instant;

use quire_app::index::{CacheWrites, Index, IndexService, NameMatch};
use quire_app::vault::{NotePath, Vault};

pub(crate) struct CliCommand {
    pub name: &'static str,
    pub usage: &'static str,
    pub rank: u16,
    pub run: fn(&[String]) -> Result<(), String>,
}

pub(crate) fn all() -> Vec<&'static CliCommand> {
    let tables: &[&[CliCommand]] = &[
        search::COMMANDS,
        cache::COMMANDS,
        notes::COMMANDS,
        capture::COMMANDS,
        clipper::COMMANDS,
        tasks::COMMANDS,
        remind::COMMANDS,
        mcp::COMMANDS,
        import::COMMANDS,
        bench::COMMANDS,
        agent::COMMANDS,
        guard::COMMANDS,
        claims::COMMANDS,
        lint::COMMANDS,
        ai::COMMANDS,
        sync::COMMANDS,
        serve::COMMANDS,
        lock::COMMANDS,
        links::COMMANDS,
        prefs::COMMANDS,
        format::COMMANDS,
        #[cfg(feature = "eval")]
        eval::COMMANDS,
    ];
    let mut v: Vec<&CliCommand> = tables.iter().flat_map(|t| t.iter()).collect();
    v.sort_by_key(|c| c.rank);
    v
}

const NO_DOUBLE_DASH: usize = usize::MAX;

static LITERAL_FROM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(NO_DOUBLE_DASH);

pub(crate) fn set_literal_from(i: usize) {
    LITERAL_FROM.store(i, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn options(args: &[String]) -> &[String] {
    &args[..LITERAL_FROM.load(std::sync::atomic::Ordering::Relaxed).min(args.len())]
}

pub(crate) fn is_option(args: &[String], i: usize) -> bool {
    i < options(args).len()
}

pub(crate) fn words_without(args: &[String], from: usize, drop: &[&str]) -> Vec<String> {
    args.iter()
        .enumerate()
        .skip(from)
        .filter(|(i, a)| !(drop.contains(&a.as_str()) && is_option(args, *i)))
        .map(|(_, a)| a.clone())
        .collect()
}

pub(crate) fn has_flag(args: &[String], name: &str) -> bool {
    options(args).iter().any(|a| a == name)
}

pub(crate) fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let o = options(args);
    o.iter().position(|a| a == name).and_then(|i| o.get(i + 1)).map(String::as_str)
}

pub(crate) fn find(name: &str) -> Option<&'static CliCommand> {
    all().into_iter().find(|c| c.name == name)
}

pub(crate) fn usage() -> String {
    let mut s = String::from("quire-cli — headless Quire\n\nUSAGE:\n");
    for c in all() {
        s.push_str(c.usage);
        s.push('\n');
    }
    s.push_str("  quire-cli <command> --help                  that command's usage (put -- before text that starts with a dash)\n");
    s.push_str("  quire-cli [--no-cache] <command> …          neither read nor write the index's startup cache (also after the command)\n");
    s.push_str("  quire-cli --version                         print the version");
    s
}

static NO_CACHE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_no_cache() {
    NO_CACHE.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn is_a_value_placeholder(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '<') || word.contains(['|', ':'])
}

fn flags_that_take_a_value() -> std::collections::HashSet<String> {
    let mut texts: Vec<&str> = all().iter().map(|c| c.usage).collect();
    texts.push(serve::HELP);
    let mut out = std::collections::HashSet::new();
    for text in texts {
        let words: Vec<&str> = text.split_whitespace().map(|w| w.trim_start_matches('[')).collect();
        for pair in words.windows(2) {
            let (flag, next) = (pair[0], pair[1]);
            if flag.starts_with("--") && !flag.ends_with(']') && is_a_value_placeholder(next) {
                out.insert(flag.trim_end_matches(',').to_string());
            }
        }
    }
    out
}

pub(crate) fn take_no_cache(args: &[String]) -> Vec<String> {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let values = flags_that_take_a_value();
    let mut out = Vec::with_capacity(args.len());
    for (i, a) in args.iter().enumerate() {
        let after_value_flag = i > 0 && args.get(i - 1).is_some_and(|p| values.contains(p.as_str()));
        if i > 0 && i < end && a == "--no-cache" && !after_value_flag {
            set_no_cache();
        } else {
            out.push(a.clone());
        }
    }
    out
}

pub(crate) fn no_cache() -> bool {
    NO_CACHE.load(std::sync::atomic::Ordering::Relaxed)
}

static USAGE_ERROR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn usage_error(message: String) -> String {
    USAGE_ERROR.store(true, std::sync::atomic::Ordering::Relaxed);
    message
}

pub(crate) fn was_usage_error() -> bool {
    USAGE_ERROR.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn command_usage(c: &CliCommand) -> String {
    if c.name == "serve" { serve::HELP.to_string() } else { format!("USAGE:\n{}", c.usage) }
}

pub(crate) fn bad_usage(args: &[String]) -> String {
    let name = args.first().map_or("quire-cli", String::as_str);
    usage_error(format!("quire-cli {name}: the arguments aren't right. Run `quire-cli {name} --help` for how to use it."))
}

pub(crate) fn unknown_subcommand(args: &[String], what: &str, word: &str) -> String {
    let name = args.first().map_or("quire-cli", String::as_str);
    usage_error(format!("quire-cli {name}: unknown {what} “{word}”. Run `quire-cli {name} --help` for the commands."))
}

fn arg_name(c: &CliCommand, i: usize) -> Option<String> {
    let mut lines = c.usage.lines().map(str::trim).filter(|l| l.starts_with("quire-cli ") && l.split_whitespace().nth(1) == Some(c.name));
    let line = lines.next()?;
    let which_form_is_meant_is_unknown = lines.next().is_some();
    if which_form_is_meant_is_unknown {
        return None;
    }
    line.split_whitespace().nth(i + 1).filter(|t| t.starts_with('<')).map(|t| t.replace('…', ""))
}

pub(crate) fn arg(args: &[String], i: usize) -> Result<&str, String> {
    args.get(i).map(String::as_str).ok_or_else(|| {
        let Some(name) = args.first() else { return usage_error(usage()) };
        let missing = find(name).and_then(|c| arg_name(c, i)).unwrap_or_else(|| "a required argument".to_string());
        usage_error(format!("quire-cli {name}: missing {missing}. Run `quire-cli {name} --help` for how to use it."))
    })
}

pub(crate) fn load_settings() -> quire_app::Settings {
    let (settings, problem) = quire_app::Settings::load_reporting();
    if let Some(problem) = problem {
        eprintln!("quire: {problem}");
    }
    settings
}

pub(crate) fn open_vault(path: &str) -> Result<Vault, String> {
    let root = std::path::Path::new(path);
    quire_mcp::require_folder(root)?;
    quire_app::secure_state::open_vault(root)
}

pub(crate) fn suggest(name: &str) -> Option<&'static str> {
    fn distance(a: &str, b: &str) -> usize {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.chars().enumerate() {
            let mut prev = row[0];
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let old = row[j + 1];
                row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(old + 1);
                prev = old;
            }
        }
        row[b.len()]
    }
    all().into_iter().map(|c| (distance(name, c.name), c.name)).filter(|(d, _)| *d <= 2).min().map(|(_, n)| n)
}

pub(crate) fn unknown_command(name: &str) -> String {
    let hint = suggest(name).map_or_else(String::new, |s| format!(" Did you mean “{s}”?"));
    usage_error(format!("quire-cli: unknown command “{name}”.{hint} Run `quire-cli --help` to see the commands."))
}

pub(crate) fn load(vault: &str) -> Result<(Vault, IndexService, f64), String> {
    load_with(vault, if no_cache() { StartupCache::Ignored } else { StartupCache::Used })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartupCache {
    Used,
    Ignored,
}

pub(crate) fn load_with(vault: &str, cache: StartupCache) -> Result<(Vault, IndexService, f64), String> {
    let v = open_vault(vault)?;
    let t = Instant::now();
    let svc = IndexService::spawn();
    if cache == StartupCache::Used {
        svc.set_cache_writes(CacheWrites::WhenStale);
        svc.load_cached(v.clone(), quire_app::vault::changes::Manifest::open(&v));
    } else {
        svc.load(v.clone());
    }
    svc.flush();
    if let Some(why) = svc.take_listing_failure() {
        return Err(format!("couldn't list the notes in {vault}: {why}"));
    }
    Ok((v, svc, t.elapsed().as_secs_f64() * 1000.0))
}

pub(crate) fn this_command_line() -> Result<PathBuf, String> {
    let program = std::env::current_exe().map_err(|e| format!("Quire can't find its own program: {e}"))?;
    if program.file_stem().is_none_or(|name| name != "quire") {
        return Ok(program);
    }
    let link = program.with_file_name("quire-cli");
    if link.is_file() { Ok(link) } else { Err(format!("{} is missing. Install Quire again.", link.display())) }
}

pub(crate) fn find_note(ix: &Index, name: &str) -> Result<NotePath, String> {
    ix.resolve(name, None)
        .or_else(|| ix.quick_open(name, 1).into_iter().find(|h| h.name_match == NameMatch::AsTyped).map(|h| h.path))
        .ok_or_else(|| format!("no note matches “{name}”"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_cache_is_taken_where_it_is_a_word_of_its_own() {
        let v = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(take_no_cache(&v(&["search", "/v", "--no-cache", "rope"])), v(&["search", "/v", "rope"]));
        assert!(flags_that_take_a_value().contains("--client"), "{:?}", flags_that_take_a_value());
        assert_eq!(
            take_no_cache(&v(&["mcp", "/v", "--client", "--no-cache"])),
            v(&["mcp", "/v", "--client", "--no-cache"]),
            "the value of a flag stays"
        );
        assert_eq!(
            take_no_cache(&v(&["capture", "/v", "--", "--no-cache"])),
            v(&["capture", "/v", "--", "--no-cache"]),
            "words after -- stay"
        );
        let values = flags_that_take_a_value();
        assert!(!values.contains("--read-only") && !values.contains("--allow-private-urls"), "prose follows them in the help: {values:?}");
        assert_eq!(take_no_cache(&v(&["serve", "/v", "--read-only", "--no-cache"])), v(&["serve", "/v", "--read-only"]));
        assert!(no_cache());
    }

    #[test]
    fn a_missing_argument_is_one_line_and_an_unknown_command_gets_a_hint() {
        let e = arg(&["search".to_string(), "/v".to_string()], 2).unwrap_err();
        assert_eq!(e, "quire-cli search: missing <query>. Run `quire-cli search --help` for how to use it.");
        let e = arg(&["sync".to_string()], 1).unwrap_err();
        assert!(e.starts_with("quire-cli sync: missing") && e.lines().count() == 1, "{e}");
        let e = unknown_command("searc");
        assert!(e.contains("Did you mean “search”?") && e.contains("quire-cli --help") && e.lines().count() == 1, "{e}");
        assert!(!unknown_command("zzzzzz").contains("Did you mean"));
        assert!(was_usage_error());
    }

    #[test]
    fn help_text_has_no_stray_backslashes() {
        for c in all() {
            assert!(!c.usage.contains('\\'), "{}: {}", c.name, c.usage);
        }
    }

    #[test]
    fn help_starts_with_the_everyday_commands_and_names_are_unique() {
        let names: Vec<&str> = all().iter().map(|c| c.name).collect();
        let everyday = [
            "index",
            "search",
            "ask",
            "replace",
            "open",
            "backlinks",
            "related",
            "suggest",
            "tasks",
            "capture",
            "export",
            "pdf",
            "publish",
            "mcp",
            "import",
            "history",
            "calc",
            "bench",
        ];
        assert_eq!(&names[..everyday.len()], everyday);
        let u = usage();
        assert!(u.starts_with("quire-cli — headless Quire\n\nUSAGE:\n  quire-cli index     <vault>"));
        assert!(u.contains("  quire-cli agent"));
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "names are unique");
    }
}
