// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod claude_code;
mod shell_command;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use quire_agent::{
    Actor, ActorKind, AgentStore, ChangeKind, ChangedBy, How, KnownSource, NoteChange, RevertSelector, Session, StatementOrigin,
    StatementTrust, SystemClock,
};
use quire_app::vault::NotePath;

use super::{CliCommand, arg};

pub(crate) const COMMANDS: &[CliCommand] = &[CliCommand {
    name: "guard",
    rank: 29,
    usage: "  quire-cli guard     on <folder> | off <folder>    record what Claude Code does to the notes in a folder
  quire-cli guard     report [--in <folder>] [--session S]     what a session changed, and what it removed that may be yours
  quire-cli guard     sessions [--in <folder>]                 the last sessions, newest first
  quire-cli guard     undo [note.md …] [--in <folder>] [--session S] [--all] [--write]
                      take back what the agent changed, everywhere or only in these notes; your own edits stay;
                      --all: also what may have been you or another program; a dry run without --write
  quire-cli guard     why <note.md>:<line> [--in <folder>]     who wrote this line, when and from what",
    run,
}];

const SENTENCES_SHOWN: usize = 5;
const SENTENCE_CHARS_SHOWN: usize = 100;
const SESSIONS_LISTED: usize = 10;

fn run(args: &[String]) -> Result<(), String> {
    let out = match arg(args, 1)? {
        "on" => turn_on(Path::new(arg(args, 2)?))?,
        "off" => turn_off(Path::new(arg(args, 2)?))?,
        "hook" => claude_code::answer(&open(Path::new(arg(args, 2)?))?, std::io::stdin().lock())?,
        "report" => {
            let guarded = Guarded::from_args(args)?;
            report(&guarded.store, &guarded.session(args)?)
        }
        "sessions" => sessions(&Guarded::from_args(args)?.store),
        "undo" => {
            let guarded = Guarded::from_args(args)?;
            let notes = named_notes(args).iter().map(|n| guarded.note(n)).collect::<Result<Vec<_>, _>>()?;
            undo(&guarded.store, &guarded.session(args)?, notes, args)
        }
        "why" => {
            let guarded = Guarded::from_args(args)?;
            let (note, line) = note_and_line(arg(args, 2)?, "guard why")?;
            why(&guarded.store, &guarded.note(note)?, line)?
        }
        other => return Err(super::unknown_subcommand(args, "command", other)),
    };
    print!("{out}");
    Ok(())
}

fn open(folder: &Path) -> Result<AgentStore, String> {
    let vault = super::open_vault(&folder.to_string_lossy())?;
    Ok(AgentStore::open(&vault, quire_app::device::this_device(), std::sync::Arc::new(SystemClock)))
}

pub(super) struct Guarded {
    pub(super) store: AgentStore,
    root: PathBuf,
}

impl Guarded {
    pub(super) fn from_args(args: &[String]) -> Result<Self, String> {
        let here = match super::flag_value(args, "--in") {
            Some(folder) => PathBuf::from(folder),
            None => std::env::current_dir().map_err(|e| e.to_string())?,
        };
        let here = here.canonicalize().map_err(|e| format!("{}: {e}", here.display()))?;
        let root = here.ancestors().find(|a| a.join(".quire").is_dir()).ok_or_else(|| {
            format!("Guard isn't on in {} or a folder above it. Turn it on with: quire-cli guard on <folder>", here.display())
        })?;
        Ok(Self { store: open(root)?, root: root.to_path_buf() })
    }

    fn session(&self, args: &[String]) -> Result<Session, String> {
        if let Some(id) = super::flag_value(args, "--session") {
            return self.store.logged_session(id).ok_or_else(|| format!("no session “{id}” is recorded in this folder"));
        }
        let newest = || self.store.newest_sessions().into_iter().next();
        let chosen = self.store.last_session_with_changes().or_else(newest);
        chosen.ok_or_else(|| "no session is recorded in this folder yet".to_string())
    }

    pub(super) fn note(&self, named: &str) -> Result<NotePath, String> {
        let from_here = std::env::current_dir().ok().map(|d| d.join(named)).and_then(|p| note_in(&self.root, &p));
        let note = from_here.filter(|n| self.store.vault().exists(n)).unwrap_or_else(|| NotePath::new(named));
        quire_agent::canonical_path(&note).map_err(|e| format!("{named}: {e}"))
    }
}

fn note_in(root: &Path, file: &Path) -> Option<NotePath> {
    let is_a_link = file.symlink_metadata().is_ok_and(|m| m.is_symlink());
    let as_stored = if is_a_link { None } else { file.canonicalize().ok() };
    let real = as_stored.or_else(|| Some(file.parent()?.canonicalize().ok()?.join(file.file_name()?)))?;
    let parts: Option<Vec<&str>> = real.strip_prefix(root).ok()?.components().map(|c| c.as_os_str().to_str()).collect();
    Some(NotePath::new(parts?.join("/")))
}

fn named_notes(args: &[String]) -> Vec<&str> {
    let mut named = Vec::new();
    let mut rest = args.iter().skip(2).map(String::as_str);
    while let Some(a) = rest.next() {
        match a {
            "--in" | "--session" => drop(rest.next()),
            flag if flag.starts_with("--") => {}
            note => named.push(note),
        }
    }
    named
}

pub(super) fn note_and_line<'a>(place: &'a str, command: &str) -> Result<(&'a str, usize), String> {
    let parsed = place.rsplit_once(':').and_then(|(note, line)| Some((note, line.parse().ok().filter(|l| *l > 0)?)));
    parsed.ok_or_else(|| format!("say which line, as in: quire-cli {command} {}:12", place.trim_end_matches(':')))
}

fn turn_on(folder: &Path) -> Result<String, String> {
    let root = folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    let program = super::this_command_line()?;
    std::fs::create_dir_all(root.join(".quire")).map_err(|e| format!("{}: {e}", root.join(".quire").display()))?;
    let store = open(&root)?;
    let notes = store.keep_every_note()?;
    keep_out_of_git(&root)?;
    claude_code::install(&root, &program)?;
    Ok(format!(
        "Guard is on for {} ({notes} notes). It starts with the next Claude Code session you start in this folder.\n\
         After a session: quire-cli guard report\n\
         To take it back: quire-cli guard undo\n\
         Who wrote a line: quire-cli guard why <note.md>:<line>\n\
         Old versions and the record are in {}; your notes stay as they are.\n",
        root.display(),
        root.join(".quire").display()
    ))
}

fn turn_off(folder: &Path) -> Result<String, String> {
    let root = folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    let was_on = claude_code::uninstall(&root)?;
    Ok(if was_on {
        format!("Guard is off for {}. What it recorded stays in .quire, so report, undo and why still work.\n", root.display())
    } else {
        format!("Guard wasn't on for {}.\n", root.display())
    })
}

fn folder_git_shares_between_worktrees(git: &Path) -> Result<Option<PathBuf>, String> {
    if git.is_dir() {
        return Ok(Some(git.to_path_buf()));
    }
    let named_in = |file: &Path| std::fs::read_to_string(file).map(|text| text.trim_end_matches(['\r', '\n']).to_string());
    let link = named_in(git).map_err(|e| format!("{}: {e}", git.display()))?;
    let named = link.strip_prefix("gitdir: ").map(|own| git.parent().unwrap_or(git).join(own));
    let Some(own) = named.filter(|own| own.is_dir()) else { return Ok(None) };
    let commondir = own.join("commondir");
    match named_in(&commondir) {
        Ok(shared) => Ok(Some(own.join(shared))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Some(own)),
        Err(e) => Err(format!("{}: {e}", commondir.display())),
    }
}

fn keep_out_of_git(root: &Path) -> Result<(), String> {
    const OURS: [&str; 3] = ["**/.quire/*", "!**/.quire/shared/", "**/.claude/settings.local.json"];
    let Some(git) = root.ancestors().map(|a| a.join(".git")).find(|git| git.exists()) else {
        return Ok(());
    };
    let Some(info) = folder_git_shares_between_worktrees(&git)?.map(|shared| shared.join("info")) else {
        return Ok(());
    };
    let file = info.join("exclude");
    let mut text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    if text.lines().any(|l| l == OURS[0]) {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&OURS.join("\n"));
    text.push('\n');
    std::fs::create_dir_all(&info).map_err(|e| format!("{}: {e}", info.display()))?;
    quire_base::fs::write_atomic(&file, text.as_bytes(), quire_base::fs::Options::STATE).map_err(|e| format!("{}: {e}", file.display()))
}

pub(crate) fn by_the_agent_and_maybe_by_you(changes: Vec<NoteChange>) -> (Vec<NoteChange>, Vec<NoteChange>) {
    changes.into_iter().partition(|c| c.by > ChangedBy::Anyone)
}

pub(crate) fn describe(changes: &[NoteChange]) -> String {
    let mut out = String::new();
    for c in changes {
        let kind = match c.kind {
            ChangeKind::Created => "new",
            ChangeKind::Edited => "edited",
            ChangeKind::Deleted => "deleted",
        };
        let how = if c.by == ChangedBy::ItsCommand { "  (while its shell command ran)" } else { "" };
        let _ = writeln!(out, "  {kind:<8} {}{how}", printable(c.note.as_str()));
        for sentence in c.removed_of_yours.iter().take(SENTENCES_SHOWN) {
            let _ = writeln!(out, "           - {}", shortened(sentence));
        }
        if c.removed_of_yours.len() > SENTENCES_SHOWN {
            let _ = writeln!(out, "           - … and {} more", c.removed_of_yours.len() - SENTENCES_SHOWN);
        }
    }
    out
}

fn removed_of_yours(changes: &[NoteChange]) -> usize {
    changes.iter().map(|c| c.removed_of_yours.len()).sum()
}

fn sentences(n: usize) -> String {
    format!("{n} sentence{}", if n == 1 { "" } else { "s" })
}

pub(super) fn shortened(sentence: &str) -> String {
    let one_line = printable(&sentence.split_whitespace().collect::<Vec<_>>().join(" "));
    if one_line.chars().count() <= SENTENCE_CHARS_SHOWN {
        return one_line;
    }
    format!("{}…", one_line.chars().take(SENTENCE_CHARS_SHOWN).collect::<String>())
}

pub(crate) fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn title(session: &Session) -> String {
    let (agent, id) = (printable(claude_code::name_of(&session.agent)), printable(&session.id));
    format!("{agent}, started {} (session {id})", quire_app::local_time_fmt(session.started))
}

fn report(store: &AgentStore, session: &Session) -> String {
    let (by_agent, maybe_yours) = by_the_agent_and_maybe_by_you(store.session_changes(session));
    let mut out = format!("{}\n", title(session));
    if by_agent.is_empty() {
        out.push_str("The agent changed no notes.\n");
    } else {
        let _ = writeln!(out, "Changed by the agent:\n{}", describe(&by_agent).trim_end());
        let removed = removed_of_yours(&by_agent);
        if removed > 0 {
            let _ = writeln!(out, "It removed or reworded {} that may be yours (marked - above).", sentences(removed));
        }
        let _ = writeln!(out, "Take it back: quire-cli guard undo --session {}", printable(&session.id));
    }
    if !maybe_yours.is_empty() {
        let _ = write!(
            out,
            "\nChanged meanwhile by you or another program (undo leaves these, unless you add --all):\n{}",
            describe(&maybe_yours)
        );
    }
    out
}

fn sessions(store: &AgentStore) -> String {
    let mut out = String::new();
    for session in store.newest_sessions().iter().take(SESSIONS_LISTED) {
        let changed = by_the_agent_and_maybe_by_you(store.session_changes(session)).0.len();
        let _ = writeln!(out, "{}: {changed} note{} changed", title(session), if changed == 1 { "" } else { "s" });
    }
    if out.is_empty() { "No session is recorded in this folder yet.\n".into() } else { out }
}

fn undo(store: &AgentStore, session: &Session, notes: Vec<NotePath>, args: &[String]) -> String {
    let what = RevertSelector {
        session: Some(session.id.clone()),
        paths: (!notes.is_empty()).then_some(notes),
        also_by_anyone: super::has_flag(args, "--all"),
        ..RevertSelector::default()
    };
    format!("{}\n{}", title(session), super::agent::revert(store, &what, super::has_flag(args, "--write")))
}

fn why(store: &AgentStore, note: &NotePath, line: usize) -> Result<String, String> {
    let text = store.vault().read(note).map_err(|e| format!("{note}: {e}"))?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let Some(here) = lines.get(line - 1) else {
        return Err(format!("{note} has {} lines", lines.len()));
    };
    let start: usize = lines[..line - 1].iter().map(|l| l.len()).sum();
    let end = start + here.len();
    let on_this_line = store.origins(note, &text).into_iter().filter(|o| o.range.start < end && start < o.range.end);
    let told: Vec<String> = on_this_line.map(|o| explain(store, note, &text, &o)).collect();
    Ok(if told.is_empty() { format!("{note}:{line} holds no words.\n") } else { told.join("\n") })
}

fn explain(store: &AgentStore, note: &NotePath, text: &str, statement: &StatementOrigin) -> String {
    let mut out = format!("“{}”\n", shortened(&text[statement.range.clone()]));
    let (sessions, by) = store.sessions_behind(note, statement);
    let during = sessions.first().map_or_default(|s| format!(" in session {}", s.id));
    let _ = match &statement.made_by {
        None => writeln!(out, "  No record of who wrote it: it was there before Quire kept one, or you typed it."),
        Some((actor, at)) if actor.kind == ActorKind::Unknown => {
            let at = quire_app::local_time_fmt(*at);
            match sessions.first().map(|s| claude_code::name_of(&s.agent)) {
                Some(agent) if by == ChangedBy::ItsCommand => {
                    writeln!(out, "  Written while a shell command of {agent} ran{during}, {at}: most likely by that command.")
                }
                Some(agent) => writeln!(out, "  Written outside Quire while {agent} was open, {at}: by you or another program."),
                None => writeln!(out, "  Written outside Quire, {at}. Who did it isn't known."),
            }
        }
        Some((actor, at)) => writeln!(out, "  Written by {}, {}{during}.", writer(actor), quire_app::local_time_fmt(*at)),
    };
    if let Some(agent) = &statement.suggested_by {
        let _ = writeln!(out, "  Suggested by {agent}, and accepted.");
    }
    for known in &statement.sources {
        let _ = writeln!(out, "  {}", describe_source(known));
    }
    match statement.trust {
        StatementTrust::Untrusted => out.push_str("  It may rest on an untrusted source, and nobody has checked it.\n"),
        StatementTrust::Checked => out.push_str("  You checked it in Quire.\n"),
        StatementTrust::Trusted => {}
    }
    out
}

fn writer(actor: &Actor) -> String {
    if actor.kind == ActorKind::Human { "you".into() } else { actor.label.clone() }
}

fn describe_source(known: &KnownSource) -> String {
    let source = known.source.note_path().map_or_else(|| known.source.uri.clone(), |p| p.to_string());
    match known.how {
        Some(How::Copied) => format!("The same words are in {source}, which the writer had read."),
        Some(_) => format!("The writer named {source} as its source."),
        None => format!("{source} had been read before this was written."),
    }
}

#[cfg(test)]
mod tests;
