// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::ops::Range;

use quire_agent::{AgentStore, FalseClaim, Resting, RestsBy, statements};

use super::guard::{Guarded, note_and_line, printable, shortened};
use super::{CliCommand, arg};

pub(crate) const COMMANDS: &[CliCommand] = &[CliCommand {
    name: "claims",
    rank: 30,
    usage: "  quire-cli claims    false <note.md>:<line> [--sentence N] [--instead \"what is true\"] [--in <folder>]
                      mark a sentence false and list every sentence that rests on it; agents are told
  quire-cli claims    list [--in <folder>]           the sentences marked false
  quire-cli claims    show <N> [--in <folder>]       what rests on one of them
  quire-cli claims    correct <N> [--in <folder>]    suggest the correction wherever the same sentence stands
  quire-cli claims    restore <N> [--in <folder>]    take the mark back",
    run,
}];

fn run(args: &[String]) -> Result<(), String> {
    let what = arg(args, 1)?;
    if !["false", "list", "show", "correct", "restore"].contains(&what) {
        return Err(super::unknown_subcommand(args, "command", what));
    }
    let guarded = Guarded::from_args(args)?;
    guarded.store.decided_from_command_line();
    print!("{}", answer(&guarded, what, args)?);
    Ok(())
}

fn answer(guarded: &Guarded, what: &str, args: &[String]) -> Result<String, String> {
    let store = &guarded.store;
    match what {
        "false" => mark_false(guarded, args),
        "list" => Ok(list(store)),
        "show" => Ok(show(store, &chosen(store, args)?)),
        "correct" => correct(store, &chosen(store, args)?),
        _ => {
            let claim = chosen(store, args)?;
            store.take_back_claim(&claim)?;
            Ok(format!("No longer marked false: “{}”\n", shortened(&claim.words)))
        }
    }
}

fn newest_first(store: &AgentStore) -> Vec<FalseClaim> {
    let mut claims = store.false_claims();
    claims.sort_by_key(|c| std::cmp::Reverse(c.at));
    claims
}

fn chosen(store: &AgentStore, args: &[String]) -> Result<FalseClaim, String> {
    let named = arg(args, 2)?;
    let place = named.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
    place.and_then(|n| newest_first(store).into_iter().nth(n)).ok_or_else(|| format!("no claim “{named}”: see quire-cli claims list"))
}

fn mark_false(guarded: &Guarded, args: &[String]) -> Result<String, String> {
    let (note, line) = note_and_line(arg(args, 2)?, "claims false")?;
    let note = guarded.note(note)?;
    let text = guarded.store.vault().read(&note).map_err(|e| format!("{note}: {e}"))?;
    let at = sentence_on_line(&text, line, super::flag_value(args, "--sentence"))?;
    let claim = guarded.store.mark_false(&note, &text, at.start, super::flag_value(args, "--instead"))?;
    let mut out = format!("Marked false: “{}”\nAgents that read these notes through Quire are told.\n\n", shortened(&claim.words));
    out.push_str(&show(&guarded.store, &claim));
    Ok(out)
}

fn sentence_on_line(text: &str, line: usize, chosen: Option<&str>) -> Result<Range<usize>, String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let here = lines.get(line - 1).ok_or_else(|| format!("the note has {} lines", lines.len()))?;
    let start: usize = lines[..line - 1].iter().map(|l| l.len()).sum();
    let end = start + here.len();
    let on_line: Vec<Range<usize>> = statements(text).into_iter().map(|s| s.range).filter(|r| r.start < end && start < r.end).collect();
    match (on_line.as_slice(), chosen) {
        ([], _) => Err(format!("line {line} holds no words")),
        ([only], None) => Ok(only.clone()),
        (several, Some(n)) => {
            let place = n.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
            place.and_then(|n| several.get(n).cloned()).ok_or_else(|| format!("line {line} has {} sentences", several.len()))
        }
        (several, None) => {
            let mut which = format!("line {line} has {} sentences; add --sentence N:\n", several.len());
            for (i, range) in several.iter().enumerate() {
                writeln!(which, "  {}  {}", i + 1, shortened(&text[range.clone()])).expect("a String takes any text");
            }
            Err(which.trim_end().to_string())
        }
    }
}

fn list(store: &AgentStore) -> String {
    let claims = newest_first(store);
    if claims.is_empty() {
        return "No sentence is marked false.\n".into();
    }
    let mut out = String::new();
    for (i, claim) in claims.iter().enumerate() {
        let _ = writeln!(
            out,
            "{}  “{}”\n   {}, {}",
            i + 1,
            shortened(&claim.words),
            printable(claim.note.as_str()),
            quire_app::local_time_fmt(claim.at)
        );
        if let Some(instead) = &claim.instead {
            writeln!(out, "   True instead: {}", shortened(instead)).expect("a String takes any text");
        }
    }
    out
}

fn show(store: &AgentStore, claim: &FalseClaim) -> String {
    let resting = store.what_rests_on(claim);
    let mut out = String::new();
    for (title, kinds) in [
        ("The same sentence stands in", &[RestsBy::SameWords][..]),
        ("Rests on it", &[RestsBy::Reworded, RestsBy::NamingIt, RestsBy::NamingItsNote]),
        ("May rest on it (written by an agent that had read it, about the same things)", &[RestsBy::ReadingIt]),
    ] {
        let of_kind: Vec<&Resting> = resting.iter().filter(|r| kinds.contains(&r.by)).collect();
        if of_kind.is_empty() {
            continue;
        }
        writeln!(out, "{title}:").expect("a String takes any text");
        for r in of_kind {
            writeln!(out, "  {}:{}  {}", printable(r.note.as_str()), r.line, shortened(&r.words)).expect("a String takes any text");
        }
    }
    if resting.is_empty() {
        out.push_str("No note holds it any more, and nothing is known to rest on it.\n");
    }
    out.push_str("Only what agents wrote while Quire was watching can be traced.\n");
    out
}

fn correct(store: &AgentStore, claim: &FalseClaim) -> Result<String, String> {
    Ok(match store.suggest_correction(claim)? {
        Some(id) => format!("Suggested: {id}. Review it in Quire, or: quire-cli agent show <vault> {id}, then accept or reject.\n"),
        None => "The sentence stands in no note that may be changed.\n".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claim_is_marked_shown_corrected_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".quire")).unwrap();
        std::fs::write(dir.path().join("Facts.md"), "Ropes hold. Refunds take thirty days to arrive.\n").unwrap();
        std::fs::write(dir.path().join("Other.md"), "- Refunds take thirty days to arrive.\n").unwrap();
        let claims = |args: &[&str]| {
            let folder = dir.path().to_str().unwrap();
            let args: Vec<String> = [&["claims"], args, &["--in", folder]].concat().into_iter().map(str::to_string).collect();
            let guarded = Guarded::from_args(&args)?;
            guarded.store.decided_from_command_line();
            answer(&guarded, &args[1], &args)
        };
        assert!(claims(&["false", "Facts.md:1"]).unwrap_err().contains("2  Refunds take"));
        let marked = claims(&["false", "Facts.md:1", "--sentence", "2", "--instead", "Refunds take five days."]).unwrap();
        assert!(marked.contains("Facts.md:1") && marked.contains("Other.md:1"), "{marked}");
        assert!(claims(&["list"]).unwrap().contains("True instead: Refunds take five days."));
        assert!(claims(&["correct", "1"]).unwrap().starts_with("Suggested: "));
        assert!(claims(&["restore", "2"]).is_err());
        claims(&["restore", "1"]).unwrap();
        assert_eq!(claims(&["list"]).unwrap(), "No sentence is marked false.\n");
    }
}
