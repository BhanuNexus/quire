// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![expect(clippy::disallowed_methods, reason = "this module is the one place that runs git (run_git, with its trust checks)")]

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command as Proc, Stdio};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::{Deserialize, Serialize};

use quire_vault::{NotePath, VaultEvent, VaultPrefs};

use crate::decor::StatusItem;
use crate::git_trust::{RepoDirs, TrustStore, find_repo};
use crate::workspace::{NoticeLevel, Workspace};

pub const TIMEOUT: Duration = Duration::from_mins(1);
pub const MIN_VERSION: (u32, u32) = (2, 30);
const STATUS_EVERY: Duration = Duration::from_mins(1);
const STATUS_AFTER_CHANGE: Duration = Duration::from_secs(2);
pub const SYNC_ON: &str =
    "Quire Sync is on for this vault, so git only commits here: pulling or pushing as well would have two systems writing the same files.";
pub const NOT_TRUSTED: &str = "Git is off for this repository because you haven't trusted it on this computer. A repository's own settings and hooks can run programs whenever git runs, so Quire runs no git in it until you trust it.";
pub const TRUST_WARNING: &str = "A git repository's own settings and hooks can run programs on this computer whenever git runs in it. They travel with the folder: a repository that was copied, unpacked, downloaded or synced here brings them along. Trust only repositories whose origin you know, such as ones you created or cloned yourself.";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GitPrefs {
    pub auto_commit: bool,
    pub commit_after_idle_s: u64,
    pub message: String,
    pub pull_on_start: bool,
    pub push_after_commit: bool,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for GitPrefs {
    fn default() -> Self {
        Self {
            auto_commit: false,
            commit_after_idle_s: 600,
            message: "Quire: {{count}} notes".into(),
            pull_on_start: false,
            push_after_commit: false,
            other: toml::Table::new(),
        }
    }
}

impl GitPrefs {
    pub fn automatic(&self) -> Vec<&'static str> {
        [
            (self.auto_commit, "commit by itself"),
            (self.pull_on_start, "pull when the vault opens"),
            (self.push_after_commit, "push after each commit"),
        ]
        .into_iter()
        .filter_map(|(on, what)| on.then_some(what))
        .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub at: i64,
    pub subject: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changed: Vec<String>,
    pub nested: Vec<String>,
}

#[derive(Debug)]
enum Op {
    Detect { opening: bool },
    Status,
    Commit { auto: bool },
    Pull,
    Push,
    Log(NotePath),
    Show { hash: String, path: String },
}

#[derive(Debug)]
enum Done {
    Detected { opening: bool, found: Option<RepoDirs>, trusted: bool, version: Result<String, String> },
    Status(Result<Status, String>),
    Committed { auto: bool, result: Result<Option<usize>, String>, nested: Vec<String> },
    Pulled(Result<String, String>),
    Pushed(Result<String, String>),
    Log(NotePath, Result<Vec<LogEntry>, String>),
    Shown { hash: String, result: Result<String, String> },
}

#[derive(Debug)]
pub struct GitState {
    pub repo: bool,
    pub found: Option<RepoDirs>,
    pub trusted: bool,
    pub unavailable: Option<String>,
    pub version: String,
    pub root: Option<PathBuf>,
    pub trust: TrustStore,
    pub prefs: GitPrefs,
    pub status: Option<Status>,
    pub busy: Vec<&'static str>,
    pub last: Option<(String, bool)>,
    pub log: Option<(NotePath, Result<Vec<LogEntry>, String>)>,
    pub shown: Option<(String, Result<String, String>)>,
    told_nested: std::collections::HashSet<String>,
    pending_change: bool,
    last_change: Option<Instant>,
    status_at: Option<Instant>,
    started: bool,
    tx: Sender<Done>,
    rx: Receiver<Done>,
}

impl Default for GitState {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        Self {
            repo: false,
            found: None,
            trusted: false,
            unavailable: None,
            version: String::new(),
            root: None,
            trust: TrustStore::default(),
            prefs: GitPrefs::default(),
            status: None,
            busy: Vec::new(),
            last: None,
            log: None,
            shown: None,
            told_nested: std::collections::HashSet::new(),
            pending_change: false,
            last_change: None,
            status_at: None,
            started: false,
            tx,
            rx,
        }
    }
}

#[cfg(test)]
pub(crate) static SPAWNED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

const ENV_THAT_REDIRECTS_GIT_TO_ANOTHER_REPOSITORY: [&str; 9] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_NAMESPACE",
];

pub fn run_git(trust: &TrustStore, repo: &RepoDirs, dir: &Path, args: &[&str]) -> Result<String, String> {
    if find_repo(dir).as_ref() != Some(repo) || !trust.is_trusted(repo) {
        return Err(NOT_TRUSTED.into());
    }
    spawn_git_in_trusted(repo, dir, args)
}

pub fn nested_message(path: &str) -> String {
    format!(
        "Quire doesn't commit “{path}”: it is a separate git repository inside the vault, and Quire runs no git in it. Use git yourself if you mean to add it."
    )
}

fn without_verbatim_prefix(path: &str) -> String {
    path.strip_prefix(r"\\?\UNC\").map_or_else(
        || match path.strip_prefix(r"\\?\") {
            Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
            _ => path.to_string(),
        },
        |rest| format!(r"\\{rest}"),
    )
}

fn for_git(path: &Path) -> std::ffi::OsString {
    match path.to_str() {
        Some(text) if cfg!(windows) => without_verbatim_prefix(text).into(),
        _ => path.as_os_str().to_os_string(),
    }
}

fn spawn_git_in_trusted(repo: &RepoDirs, dir: &Path, args: &[&str]) -> Result<String, String> {
    #[cfg(test)]
    SPAWNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(dir.to_path_buf());
    let mut git_dir = std::ffi::OsString::from("--git-dir=");
    git_dir.push(for_git(repo.git_dir()));
    let mut work_tree = std::ffi::OsString::from("--work-tree=");
    work_tree.push(for_git(repo.root()));
    let mut git = Proc::new("git");
    for name in ENV_THAT_REDIRECTS_GIT_TO_ANOTHER_REPOSITORY {
        git.env_remove(name);
    }
    let mut child = git
        .arg(git_dir)
        .arg(work_tree)
        .arg("-c")
        .arg("core.quotepath=off")
        .arg("-c")
        .arg("safe.bareRepository=explicit")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env("GCM_INTERACTIVE", "never")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "Git isn't installed (or isn't on the PATH). Install git to use it from Quire.".to_string()
            } else {
                format!("Couldn't run git: {e}")
            }
        })?;
    let mut out = child.stdout.take().ok_or("no stdout")?;
    let mut err = child.stderr.take().ok_or("no stderr")?;
    let out_t = std::thread::Builder::new()
        .name("quire-git-stdout".into())
        .spawn(move || {
            let mut s = Vec::new();
            out.read_to_end(&mut s).map(|_| s)
        })
        .expect("the system starts a thread");
    let err_t = std::thread::Builder::new()
        .name("quire-git-stderr".into())
        .spawn(move || {
            let mut s = Vec::new();
            err.read_to_end(&mut s).map(|_| s)
        })
        .expect("the system starts a thread");
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if started.elapsed() > TIMEOUT => {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "the error below says git was stopped; one that can't be is left to the system"
                )]
                let _ = child.kill().and_then(|()| child.wait());
                return Err(format!("git {} took longer than {} s and was stopped", args.first().unwrap_or(&""), TIMEOUT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("Couldn't wait for git: {e}")),
        }
    };
    let stdout = out_t.join().unwrap_or_else(|_| Err(std::io::Error::other("the reader stopped")));
    let stderr = err_t.join().unwrap_or_else(|_| Ok(Vec::new())).unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr);
    if status.success() {
        let out = stdout.map_err(|e| format!("Couldn't read what git {} said: {e}", args.first().unwrap_or(&"")))?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    } else {
        let msg = stderr.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("hint:")).collect::<Vec<_>>().join(" ");
        Err(if msg.is_empty() { format!("git {} failed ({status})", args.first().unwrap_or(&"")) } else { msg })
    }
}

pub fn parse_version(s: &str) -> Option<(u32, u32)> {
    let v = s.split_whitespace().find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let mut it = v.split('.');
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

fn detect(trust: &TrustStore, vault: &Path, opening: bool) -> Done {
    let Some(found) = find_repo(vault) else {
        return Done::Detected { opening, found: None, trusted: false, version: Err("This vault isn't in a git repository.".into()) };
    };
    if !trust.is_trusted(&found) {
        return Done::Detected { opening, found: Some(found), trusted: false, version: Err(NOT_TRUSTED.into()) };
    }
    let version = run_git(trust, &found, found.root(), &["--version"]).and_then(|v| {
        let version = v.trim().to_string();
        match parse_version(&version) {
            Some(v) if v >= MIN_VERSION => Ok(version),
            _ => Err(format!("{version} is too old; Quire needs git {}.{} or newer", MIN_VERSION.0, MIN_VERSION.1)),
        }
    });
    Done::Detected { opening, found: Some(found), trusted: true, version }
}

fn quire_commits(path: &str, prefix: &str) -> bool {
    let rel = path.strip_prefix(prefix).unwrap_or(path);
    !rel.starts_with(".quire/") || rel.starts_with(".quire/shared/")
}

fn vault_prefix(root: &Path, vault: &Path) -> String {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canon(vault).strip_prefix(canon(root)).map_or_else(
        |_| String::new(),
        |p| {
            let s = p.to_string_lossy().replace('\\', "/");
            if s.is_empty() { s } else { format!("{s}/") }
        },
    )
}

pub fn parse_status(out: &str, prefix: &str) -> Status {
    let mut st = Status::default();
    for line in out.lines() {
        if let Some(b) = line.strip_prefix("# branch.head ") {
            st.branch = b.to_string();
        } else if let Some(u) = line.strip_prefix("# branch.upstream ") {
            st.upstream = Some(u.to_string());
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            for part in ab.split_whitespace() {
                if let Some(a) = part.strip_prefix('+') {
                    st.ahead = a.parse().unwrap_or(0);
                } else if let Some(b) = part.strip_prefix('-') {
                    st.behind = b.parse().unwrap_or(0);
                }
            }
        } else if let Some(p) = porcelain_v2_path(line)
            && p.starts_with(prefix)
            && quire_commits(p, prefix)
        {
            let is_repository_of_its_own = line.starts_with(UNTRACKED) && p.ends_with('/');
            if is_repository_of_its_own {
                st.nested.push(p.to_string());
            } else {
                st.changed.push(p.to_string());
            }
        }
    }
    st
}

const CHANGED: char = '1';
const RENAMED: char = '2';
const UNMERGED: char = 'u';
const UNTRACKED: char = '?';

fn porcelain_v2_path(line: &str) -> Option<&str> {
    let path_after = |fields: usize| line.splitn(fields + 1, ' ').nth(fields);
    match line.chars().next()? {
        CHANGED => path_after(8),
        RENAMED => path_after(9).map(|new_and_old| new_and_old.split_once('\t').map_or(new_and_old, |(new, _)| new)),
        UNMERGED => path_after(10),
        UNTRACKED => line.strip_prefix("? "),
        _ => None,
    }
}

const GITLINK_MODE: &str = "160000 ";

struct Repo<'a> {
    trust: &'a TrustStore,
    dirs: &'a RepoDirs,
    vault_prefix: &'a str,
}

impl Repo<'_> {
    fn root(&self) -> &Path {
        self.dirs.root()
    }

    fn vault_folder(&self) -> PathBuf {
        if self.vault_prefix.is_empty() { self.root().to_path_buf() } else { self.root().join(self.vault_prefix) }
    }

    fn git(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        run_git(self.trust, self.dirs, dir, args)
    }

    fn status(&self) -> Result<Status, String> {
        self.git(
            &self.vault_folder(),
            &[
                "-c",
                "status.relativePaths=false",
                "status",
                "--porcelain=v2",
                "--branch",
                "--untracked-files=all",
                "--ignore-submodules=all",
                "--",
                ".",
            ],
        )
        .map(|o| parse_status(&o, self.vault_prefix))
    }

    fn submodules(&self) -> Result<Vec<String>, String> {
        let out = self.git(&self.vault_folder(), &["ls-files", "--stage", "-z", "--full-name", "--", "."])?;
        Ok(out.split('\0').filter(|e| e.starts_with(GITLINK_MODE)).filter_map(|e| e.split_once('\t').map(|(_, p)| p.to_string())).collect())
    }

    fn commit(&self, message: &str) -> (Result<Option<usize>, String>, Vec<String>) {
        match self.status() {
            Ok(before) => {
                let nested = before.nested.clone();
                (self.commit_after(&before, message), nested)
            }
            Err(e) => (Err(e), Vec::new()),
        }
    }

    fn commit_after(&self, before: &Status, message: &str) -> Result<Option<usize>, String> {
        let dir = self.vault_folder();
        if before.changed.is_empty() {
            return Ok(None);
        }
        let mut separate_repositories: Vec<String> = before.nested.iter().map(|p| p.trim_end_matches('/').to_string()).collect();
        separate_repositories.extend(self.submodules()?);
        let skip: Vec<String> = separate_repositories.iter().map(|p| format!(":(exclude,top,literal){p}")).collect();
        let with_skip = |paths: &[&str]| -> Vec<String> {
            ["add", "-A", "--"].iter().chain(paths).map(|a| (*a).to_string()).chain(skip.iter().cloned()).collect()
        };
        let args = with_skip(&[".", ":(exclude).quire"]);
        self.git(&dir, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
        if dir.join(".quire/shared").is_dir() {
            let args = with_skip(&[".quire/shared"]);
            self.git(&dir, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
        let n = before.changed.len();
        let msg = message.replace("{{count}}", &n.to_string());
        let msg = if msg.trim().is_empty() { format!("Quire: {n} notes") } else { msg };
        match self.git(&dir, &["commit", "-q", "-m", &msg]) {
            Ok(_) => Ok(Some(n)),
            Err(e) if e.contains("nothing to commit") || e.contains("no changes added") => Ok(None),
            Err(e) if e.contains("Please tell me who you are") || e.contains("unable to auto-detect email") => {
                Err("Git doesn't know your name and email yet. Set them with git config user.name and user.email.".into())
            }
            Err(e) => Err(e),
        }
    }

    fn log(&self, rel: &str) -> Result<Vec<LogEntry>, String> {
        self.git(self.root(), &["log", "--follow", "-n", "200", "--name-only", "--format=%x1e%H%x1f%h%x1f%an%x1f%at%x1f%s", "--", rel])
            .map(|o| parse_log(&o))
    }

    fn show(&self, hash: &str, path: &str) -> Result<String, String> {
        self.git(self.root(), &["show", "--format=", "--patch", "--no-color", "--no-ext-diff", "--no-textconv", hash, "--", path])
    }
}

const LOG_RECORD_START: char = '\x1e';
const LOG_FIELD_SEPARATOR: char = '\x1f';

pub fn parse_log(out: &str) -> Vec<LogEntry> {
    out.split(LOG_RECORD_START)
        .filter_map(|rec| {
            let mut lines = rec.trim_matches('\n').lines();
            let head = lines.next()?;
            let f: Vec<&str> = head.split(LOG_FIELD_SEPARATOR).collect();
            if f.len() < 5 {
                return None;
            }
            let path = lines.map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_string();
            Some(LogEntry {
                hash: f[0].into(),
                short: f[1].into(),
                author: f[2].into(),
                at: f[3].parse().unwrap_or(0),
                subject: f[4].into(),
                path,
            })
        })
        .collect()
}

fn run_op(trust: &TrustStore, found: Option<&RepoDirs>, vault: &Path, op: Op, message: &str) -> Done {
    let prefix = found.map_or_default(|r| vault_prefix(r.root(), vault));
    let repo = found.map(|dirs| Repo { trust, dirs, vault_prefix: &prefix });
    let need = || repo.as_ref().ok_or_else(|| "not a repository".to_string());
    match op {
        Op::Detect { opening } => detect(trust, vault, opening),
        Op::Status => Done::Status(need().and_then(Repo::status)),
        Op::Commit { auto } => {
            let (result, nested) = match need() {
                Ok(r) => r.commit(message),
                Err(e) => (Err(e), Vec::new()),
            };
            Done::Committed { auto, result, nested }
        }
        Op::Pull => Done::Pulled(need().and_then(|r| r.git(r.root(), &["pull", "--ff-only", "-q", "--no-recurse-submodules"]))),
        Op::Push => Done::Pushed(need().and_then(|r| r.git(r.root(), &["push", "-q", "--no-recurse-submodules"]))),
        Op::Log(p) => {
            let rel = format!("{prefix}{}", p.as_str());
            let r = need().and_then(|r| r.log(&rel));
            Done::Log(p, r)
        }
        Op::Show { hash, path } => {
            let r = need().and_then(|r| r.show(&hash, &path));
            Done::Shown { hash, result: r }
        }
    }
}

fn label(op: &Op) -> &'static str {
    match op {
        Op::Detect { .. } => "Checking git…",
        Op::Status => "Reading git status…",
        Op::Commit { .. } => "Committing…",
        Op::Pull => "Pulling…",
        Op::Push => "Pushing…",
        Op::Log(_) => "Reading history…",
        Op::Show { .. } => "Reading a commit…",
    }
}

fn spawn(ws: &mut Workspace, op: Op) {
    let Some(vault) = ws.vault_root().map(Path::to_path_buf) else { return };
    let st = &mut ws.features.git;
    if !matches!(op, Op::Detect { .. }) && !st.repo {
        return;
    }
    let what = label(&op);
    if !matches!(op, Op::Log(_) | Op::Show { .. }) && st.busy.contains(&what) {
        return;
    }
    st.busy.push(what);
    let found = st.found.clone();
    let trust = st.trust.clone();
    let message = st.prefs.message.clone();
    let tx = st.tx.clone();
    let started = std::thread::Builder::new().name("quire-git".into()).spawn(move || {
        crate::dropped::unheard(tx.send(run_op(&trust, found.as_ref(), &vault, op, &message)));
    });
    if let Err(e) = started {
        ws.features.git.busy.pop();
        ws.notify(NoticeLevel::Error, format!("Couldn't run git: {e}"));
    }
}

fn sync_on(ws: &Workspace) -> bool {
    ws.sync.config.is_some()
}

pub(crate) fn start(ws: &mut Workspace) {
    if ws.vault_root().is_some() && !ws.features.git.started {
        ws.features.git.started = true;
        spawn(ws, Op::Detect { opening: true });
    }
}

pub(crate) fn read_prefs(ws: &mut Workspace, prefs: &VaultPrefs) {
    ws.features.git.prefs = prefs.section("git");
}

pub fn set_prefs(ws: &mut Workspace, prefs: &GitPrefs) -> Result<(), String> {
    crate::nav::edit_prefs(ws, |p| p.set_section("git", prefs))
}

pub(crate) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    let _ = ev;
    restart_quiet_spell(&mut ws.features.git);
}

const fn restart_quiet_spell(st: &mut GitState) {
    st.pending_change = true;
}

fn forget_what_git_said(st: &mut GitState) {
    st.repo = false;
    st.root = None;
    st.status = None;
    st.last = None;
    st.log = None;
    st.shown = None;
    st.status_at = None;
}

pub fn trust(ws: &mut Workspace) -> Result<(), String> {
    let st = &mut ws.features.git;
    let found = st.found.clone().ok_or("This vault isn't in a git repository")?;
    st.trust.trust(&found)?;
    st.trusted = true;
    forget_what_git_said(st);
    spawn(ws, Op::Detect { opening: false });
    Ok(())
}

pub fn untrust(ws: &mut Workspace) -> Result<(), String> {
    let st = &mut ws.features.git;
    let Some(found) = st.found.clone() else { return Ok(()) };
    st.trust.untrust(&found)?;
    st.trusted = false;
    forget_what_git_said(st);
    st.unavailable = Some(NOT_TRUSTED.into());
    Ok(())
}

pub const fn untrusted(ws: &Workspace) -> bool {
    ws.features.git.found.is_some() && !ws.features.git.trusted
}

fn finish(ws: &mut Workspace, done: Done) {
    let st = &mut ws.features.git;
    let what = match &done {
        Done::Detected { .. } => "Checking git…",
        Done::Status(_) => "Reading git status…",
        Done::Committed { .. } => "Committing…",
        Done::Pulled(_) => "Pulling…",
        Done::Pushed(_) => "Pushing…",
        Done::Log(..) => "Reading history…",
        Done::Shown { .. } => "Reading a commit…",
    };
    if let Some(i) = st.busy.iter().position(|b| *b == what) {
        st.busy.remove(i);
    }
    match done {
        Done::Detected { opening, found, trusted, version } => {
            st.root = found.as_ref().filter(|_| trusted && version.is_ok()).map(|f| f.root().to_path_buf());
            st.found = found;
            st.trusted = trusted;
            match version {
                Ok(v) => {
                    st.repo = true;
                    st.version = v;
                    st.unavailable = None;
                }
                Err(e) => {
                    st.repo = false;
                    st.unavailable = Some(e);
                    return;
                }
            }
            restart_quiet_spell(st);
            spawn(ws, Op::Status);
            if opening && ws.features.git.prefs.pull_on_start && !sync_on(ws) {
                spawn(ws, Op::Pull);
            }
        }
        Done::Status(r) => {
            st.status_at = Some(Instant::now());
            match r {
                Ok(s) => st.status = Some(s),
                Err(e) => st.last = Some((e, true)),
            }
        }
        Done::Committed { auto, result, nested } => {
            for p in nested {
                if ws.features.git.told_nested.insert(p.clone()) {
                    ws.notify(NoticeLevel::Info, nested_message(&p));
                }
            }
            let st = &mut ws.features.git;
            match result {
                Ok(Some(n)) => {
                    st.last = Some((format!("Committed {n} file{}", if n == 1 { "" } else { "s" }), false));
                    if st.prefs.push_after_commit && !sync_on(ws) {
                        spawn(ws, Op::Push);
                    }
                }
                Ok(None) => {
                    if !auto {
                        ws.notify(NoticeLevel::Info, "Nothing to commit");
                    }
                }
                Err(e) => {
                    ws.features.git.last = Some((e.clone(), true));
                    ws.notify(NoticeLevel::Error, format!("Git commit: {e}"));
                }
            }
            spawn(ws, Op::Status);
        }
        Done::Pulled(r) | Done::Pushed(r) => {
            let pulled = what == "Pulling…";
            match r {
                Ok(_) => {
                    st.last = Some((if pulled { "Pulled" } else { "Pushed" }.into(), false));
                }
                Err(e) => {
                    let e = if pulled && (e.contains("Not possible to fast-forward") || e.contains("diverging")) {
                        "Your notes and the remote both have new commits; merge them with git (Quire doesn't merge commits).".into()
                    } else if e.contains("no upstream") || e.contains("no tracking information") {
                        "This branch has no upstream branch to pull from or push to.".into()
                    } else {
                        e
                    };
                    st.last = Some((e.clone(), true));
                    ws.notify(NoticeLevel::Error, format!("Git {}: {e}", if pulled { "pull" } else { "push" }));
                }
            }
            spawn(ws, Op::Status);
        }
        Done::Log(p, r) => st.log = Some((p, r)),
        Done::Shown { hash, result } => st.shown = Some((hash, result)),
    }
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    let mut changed = false;
    while let Ok(done) = ws.features.git.rx.try_recv() {
        finish(ws, done);
        changed = true;
    }
    if !ws.features.git.repo {
        return changed;
    }
    let st = &mut ws.features.git;
    if std::mem::take(&mut st.pending_change) {
        st.last_change = Some(now);
    }
    let edited = ws.docs().iter().filter_map(crate::Document::last_edit).max();
    let st = &ws.features.git;
    let busy = !st.busy.is_empty();
    let last_activity = [st.last_change, edited].into_iter().flatten().max();
    let status_due = st.status_at.is_none_or(|t| now.duration_since(t) >= STATUS_EVERY)
        || st.last_change.is_some_and(|c| st.status_at.is_none_or(|t| c > t) && now.duration_since(c) >= STATUS_AFTER_CHANGE);
    if !busy && status_due {
        ws.features.git.status_at = Some(now);
        spawn(ws, Op::Status);
        return true;
    }
    let st = &ws.features.git;
    let idle = quiet_spell(&st.prefs);
    let has_changes = st.status.as_ref().is_some_and(|s| !s.changed.is_empty());
    let quiet = last_activity.is_none_or(|t| now.saturating_duration_since(t) >= idle);
    let saved = ws.docs().iter().chain(&ws.features.nav.hidden).all(|d| !d.is_dirty());
    if st.prefs.auto_commit && !busy && has_changes && quiet && saved {
        commit_once_per_quiet_spell(ws);
        changed = true;
    }
    changed
}

const SHORTEST_QUIET_SPELL_S: u64 = 10;

fn quiet_spell(prefs: &GitPrefs) -> Duration {
    Duration::from_secs(prefs.commit_after_idle_s.max(SHORTEST_QUIET_SPELL_S))
}

fn commit_once_per_quiet_spell(ws: &mut Workspace) {
    if let Some(s) = ws.features.git.status.as_mut() {
        s.changed.clear();
    }
    spawn(ws, Op::Commit { auto: true });
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    let st = &ws.features.git;
    if !st.busy.is_empty() {
        return Some(Instant::now() + Duration::from_millis(100));
    }
    if !st.repo {
        return None;
    }
    let status = st.status_at.map(|t| t + STATUS_EVERY);
    let commit = (st.prefs.auto_commit && st.status.as_ref().is_some_and(|s| !s.changed.is_empty()))
        .then(|| st.last_change.map(|t| t + quiet_spell(&st.prefs)))
        .flatten();
    [status, commit].into_iter().flatten().min()
}

fn refuse_without_repository(ws: &mut Workspace) -> bool {
    if ws.features.git.repo {
        return false;
    }
    let why = ws.features.git.unavailable.clone().unwrap_or_else(|| "This vault isn't in a git repository".into());
    ws.notify(NoticeLevel::Info, why);
    true
}

pub fn commit_now(ws: &mut Workspace) {
    if refuse_without_repository(ws) {
        return;
    }
    ws.save_all();
    spawn(ws, Op::Commit { auto: false });
}

pub fn pull(ws: &mut Workspace) {
    if refuse_without_repository(ws) {
        return;
    }
    if sync_on(ws) {
        ws.notify(NoticeLevel::Info, SYNC_ON);
    } else {
        ws.save_all();
        spawn(ws, Op::Pull);
    }
}

pub fn push(ws: &mut Workspace) {
    if refuse_without_repository(ws) {
        return;
    }
    if sync_on(ws) {
        ws.notify(NoticeLevel::Info, SYNC_ON);
    } else {
        spawn(ws, Op::Push);
    }
}

pub fn can_pull_push(ws: &Workspace) -> bool {
    ws.features.git.repo && !sync_on(ws)
}

pub fn request_log(ws: &mut Workspace, path: &NotePath) {
    spawn(ws, Op::Log(path.clone()));
}

pub fn request_show(ws: &mut Workspace, entry: &LogEntry) {
    spawn(ws, Op::Show { hash: entry.hash.clone(), path: entry.path.clone() });
}

pub fn gitignore_ok(ws: &Workspace) -> bool {
    let Some(root) = ws.vault_root() else { return true };
    std::fs::read_to_string(root.join(".gitignore")).is_ok_and(|t| t.lines().any(|l| l.trim() == "!.quire/shared/"))
}

pub fn add_gitignore(ws: &Workspace) -> Result<(), String> {
    let root = ws.vault_root().ok_or("Open a vault first")?.to_path_buf();
    let path = root.join(".gitignore");
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("# Quire: app data stays on this device; vault settings travel.\n.quire/*\n!.quire/shared/\n");
    crate::atomic::write(&path, text.as_bytes(), false).map_err(|e| e.to_string())
}

pub(crate) fn status(ws: &Workspace, out: &mut Vec<StatusItem>) {
    let st = &ws.features.git;
    if untrusted(ws) {
        out.push(StatusItem {
            owner: crate::Owner::Editor,
            text: "git: off (not trusted)".into(),
            tooltip: format!("{NOT_TRUSTED}\nClick to trust it."),
            command: Some(crate::Command::GitTrust),
            warn: true,
        });
        return;
    }
    if !st.repo {
        return;
    }
    let (text, warn) = match (&st.busy.first(), &st.last, &st.status) {
        (Some(b), _, _) => ((*b).to_string(), false),
        (None, Some((_, true)), _) => ("git: error".to_string(), true),
        (None, _, Some(s)) if !s.changed.is_empty() => (format!("git: {} changed", s.changed.len()), false),
        (None, _, Some(s)) if s.ahead > 0 => (format!("git: {} to push", s.ahead), false),
        _ => ("git".to_string(), false),
    };
    let tooltip = match (&st.last, &st.status) {
        (Some((e, true)), _) => e.clone(),
        (_, Some(s)) => format!("Branch {}{}", s.branch, s.upstream.as_ref().map_or_default(|u| format!(" → {u}"))),
        _ => st.version.clone(),
    };
    out.push(StatusItem { owner: crate::Owner::Editor, text, tooltip, command: Some(crate::Command::GitCommitNow), warn });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use crate::git_trust::FILE;

    fn have_git() -> bool {
        Proc::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
    }

    fn set_up_with_git(dir: &Path, args: &[&str]) -> String {
        let out = Proc::new("git")
            .args(["-c", "user.name=Quire Test", "-c", "user.email=", "-c", "commit.gpgsign=false", "-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn init(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Quire Test"],
            &["config", "user.email", ""],
            &["config", "commit.gpgsign", "false"],
        ] {
            set_up_with_git(dir, args);
        }
    }

    fn temp_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path());
        dir
    }

    fn store() -> (tempfile::TempDir, TrustStore) {
        let cfg = tempfile::tempdir().unwrap();
        let store = TrustStore::at(cfg.path().join(FILE));
        (cfg, store)
    }

    fn trusted(store: &TrustStore, dir: &Path) -> TrustStore {
        store.trust(&find_repo(dir).unwrap()).unwrap();
        store.clone()
    }

    fn open(root: &Path, store: &TrustStore) -> Workspace {
        let mut ws = Workspace::new(Settings::default());
        ws.open_vault(root).unwrap();
        ws.features.git.trust = store.clone();
        ws
    }

    fn spawned_in(dir: &Path) -> usize {
        let dir = dir.canonicalize().unwrap();
        SPAWNED.lock().unwrap().iter().filter(|d| d.starts_with(&dir)).count()
    }

    #[track_caller]
    fn wait(ws: &mut Workspace, now: Instant) {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            ws.tick(now);
            if ws.features.git.busy.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("git didn't finish: {:?}", ws.features.git.busy);
    }

    fn turn_on_everything_automatic(vault: &Path) {
        std::fs::create_dir_all(vault.join(".quire/shared")).unwrap();
        std::fs::write(
            vault.join(".quire/shared/vault.toml"),
            "format = 1\n[git]\nauto_commit = true\ncommit_after_idle_s = 10\npull_on_start = true\npush_after_commit = true\n",
        )
        .unwrap();
    }

    #[test]
    fn porcelain_status_and_log_parse() {
        let out = "# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +2 -1\n\
                   1 .M N... 100644 100644 100644 a b notes/A b.md\n\
                   2 R. N... 100644 100644 100644 a b R100 notes/New.md\tnotes/Old.md\n\
                   ? notes/.quire/cache/x.bin\n? notes/.quire/shared/vault.toml\n? other/x.md\n";
        let s = parse_status(out, "notes/");
        assert_eq!((s.branch.as_str(), s.upstream.as_deref(), s.ahead, s.behind), ("main", Some("origin/main"), 2, 1));
        assert_eq!(s.changed, ["notes/A b.md", "notes/New.md", "notes/.quire/shared/vault.toml"]);
        let log = parse_log("\x1eh1\x1fs1\x1fAda\x1f100\x1fFirst\n\nA.md\n\x1eh2\x1fs2\x1fBo\x1f50\x1fOld name\n\nOld.md\n");
        assert_eq!(log.len(), 2);
        assert_eq!((log[1].path.as_str(), log[1].at, log[0].subject.as_str()), ("Old.md", 50, "First"));
        assert_eq!(parse_version("git version 2.43.0"), Some((2, 43)));
        assert_eq!(parse_version("git version 2.39.3 (Apple Git-146)"), Some((2, 39)));
        let p = GitPrefs { auto_commit: true, push_after_commit: true, ..GitPrefs::default() };
        assert_eq!(p.automatic(), ["commit by itself", "push after each commit"]);
        assert_eq!(GitPrefs::default().automatic(), Vec::<String>::new());
    }

    #[test]
    fn windows_paths_reach_git_without_the_verbatim_prefix() {
        assert_eq!(without_verbatim_prefix(r"\\?\C:\Users\a\Notes\.git"), r"C:\Users\a\Notes\.git");
        assert_eq!(without_verbatim_prefix(r"\\?\UNC\server\share\Notes"), r"\\server\share\Notes");
        assert_eq!(without_verbatim_prefix(r"\\?\Volume{1}\x"), r"\\?\Volume{1}\x");
        assert_eq!(without_verbatim_prefix("/home/a/Notes/.git"), "/home/a/Notes/.git");
    }

    #[test]
    fn auto_commit_makes_the_expected_commits() {
        if !have_git() {
            eprintln!("git isn't installed; skipped");
            return;
        }
        let repo = temp_repo();
        let root = repo.path();
        let (_cfg, store) = store();
        std::fs::write(root.join("A.md"), "# A\n").unwrap();
        std::fs::create_dir_all(root.join(".quire/shared")).unwrap();
        std::fs::create_dir_all(root.join(".quire/cache")).unwrap();
        std::fs::write(root.join(".quire/shared/vault.toml"), "format = 1\n[git]\nauto_commit = true\ncommit_after_idle_s = 30\n").unwrap();
        std::fs::write(root.join(".quire/cache/junk.bin"), "x").unwrap();
        let mut ws = open(root, &trusted(&store, root));
        let t0 = Instant::now();
        wait(&mut ws, t0);
        assert!(ws.features.git.repo, "{:?}", ws.features.git.unavailable);
        assert!(ws.command_available(crate::Command::GitCommitNow));
        wait(&mut ws, t0);
        assert_eq!(ws.features.git.status.as_ref().map(|s| s.changed.len()), Some(2), "A.md and vault.toml, not the cache");
        assert!(ws.features.git.prefs.auto_commit);
        ws.features.git.last_change = Some(t0);
        ws.tick(t0 + Duration::from_secs(5));
        assert!(ws.features.git.busy.is_empty(), "{:?}", ws.features.git.busy);
        wait(&mut ws, t0 + Duration::from_secs(31));
        wait(&mut ws, t0 + Duration::from_secs(31));
        let log = set_up_with_git(root, &["log", "--format=%s", "--name-only"]);
        assert!(log.starts_with("Quire: 2 notes"), "{log}");
        assert!(log.contains("A.md") && log.contains(".quire/shared/vault.toml") && !log.contains("junk"), "{log}");
        assert_eq!(ws.features.git.status.as_ref().map(|s| s.changed.len()), Some(0));
        request_log(&mut ws, &NotePath::new("A.md"));
        wait(&mut ws, t0 + Duration::from_secs(32));
        let entries = ws.features.git.log.clone().unwrap().1.unwrap();
        assert_eq!(entries.len(), 1);
        request_show(&mut ws, &entries[0]);
        wait(&mut ws, t0 + Duration::from_secs(32));
        assert!(ws.features.git.shown.as_ref().unwrap().1.as_ref().unwrap().contains("+# A"));
        ws.shutdown();
    }

    #[test]
    fn push_is_off_while_quire_sync_is_on() {
        if !have_git() {
            return;
        }
        let repo = temp_repo();
        let (_cfg, store) = store();
        let mut ws = open(repo.path(), &trusted(&store, repo.path()));
        wait(&mut ws, Instant::now());
        assert!(can_pull_push(&ws));
        ws.sync.config = Some(crate::vault_sync::SyncConfig {
            server: String::new(),
            folder: None,
            space: quire_sync::SpaceId::random().unwrap(),
            device: quire_sync::DeviceId::random().unwrap(),
            device_name: "test".into(),
            shared_state: false,
            only: Vec::new(),
            exclude: Vec::new(),
            remote: None,
        });
        assert!(!can_pull_push(&ws));
        let n = ws.notices.len();
        push(&mut ws);
        assert!(ws.features.git.busy.is_empty(), "nothing ran");
        assert!(ws.notices[n..].iter().any(|m| m.text == SYNC_ON));
        ws.sync.config = None;
        commit_now(&mut ws);
        wait(&mut ws, Instant::now());
        assert!(ws.notices.iter().any(|m| m.text == "Nothing to commit"));
        ws.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn an_untrusted_repository_runs_no_git() {
        use std::os::unix::fs::PermissionsExt as _;
        if !have_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        let (_cfg, store) = store();
        let marker = |name: &str| top.join(format!("{name}.ran"));
        let program_that_leaves_a_marker = |name: &str| {
            let p = top.join(format!("program-{name}.sh"));
            std::fs::write(&p, format!("#!/bin/sh\ntouch '{}'\ncat >/dev/null 2>&1\nexit 1\n", marker(name).display())).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let repository_with_a_commit = |dir: &Path| {
            init(dir);
            std::fs::write(dir.join("A.md"), "# A\n").unwrap();
            set_up_with_git(dir, &["add", "A.md"]);
            set_up_with_git(dir, &["commit", "-q", "-m", "init"]);
        };
        let mut cases: Vec<(&str, PathBuf)> = Vec::new();

        let index_change_hook = top.join("index-change-hook");
        repository_with_a_commit(&index_change_hook);
        std::fs::copy(program_that_leaves_a_marker("index-change-hook"), index_change_hook.join(".git/hooks/post-index-change")).unwrap();
        let time_that_makes_status_rewrite_the_index = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        std::fs::File::options()
            .write(true)
            .open(index_change_hook.join("A.md"))
            .unwrap()
            .set_modified(time_that_makes_status_rewrite_the_index)
            .unwrap();
        cases.push(("index-change-hook", index_change_hook.clone()));

        let submodule_source = top.join("submodule-source");
        repository_with_a_commit(&submodule_source);
        let superproject = top.join("submodule-fsmonitor");
        repository_with_a_commit(&superproject);
        set_up_with_git(&superproject, &["submodule", "add", "-q", &submodule_source.display().to_string(), "sub"]);
        set_up_with_git(&superproject, &["commit", "-q", "-m", "sub"]);
        set_up_with_git(
            &superproject.join("sub"),
            &["config", "core.fsmonitor", &program_that_leaves_a_marker("submodule-fsmonitor").display().to_string()],
        );
        cases.push(("submodule-fsmonitor", superproject));

        let ext_remote = top.join("ext-remote");
        repository_with_a_commit(&ext_remote);
        set_up_with_git(&ext_remote, &["config", "protocol.ext.allow", "user"]);
        set_up_with_git(&ext_remote, &["remote", "add", "origin", &format!("ext::sh -c touch% {}", marker("ext-remote").display())]);
        set_up_with_git(&ext_remote, &["config", "branch.main.remote", "origin"]);
        set_up_with_git(&ext_remote, &["config", "branch.main.merge", "refs/heads/main"]);
        cases.push(("ext-remote", ext_remote));

        if Proc::new("git").args(["lfs", "version"]).output().is_ok_and(|o| o.status.success()) {
            let lfs_extension = top.join("lfs-extension");
            repository_with_a_commit(&lfs_extension);
            let clean_command = program_that_leaves_a_marker("lfs-extension").display().to_string();
            set_up_with_git(&lfs_extension, &["config", "filter.lfs.process", "git-lfs filter-process"]);
            set_up_with_git(&lfs_extension, &["config", "filter.lfs.required", "true"]);
            set_up_with_git(&lfs_extension, &["config", "lfs.extension.x.clean", &format!("{clean_command} %f")]);
            set_up_with_git(&lfs_extension, &["config", "lfs.extension.x.smudge", &format!("{clean_command} %f")]);
            set_up_with_git(&lfs_extension, &["config", "lfs.extension.x.priority", "0"]);
            std::fs::write(lfs_extension.join(".gitattributes"), "*.md filter=lfs\n").unwrap();
            std::fs::write(lfs_extension.join("A.md"), "# B\n").unwrap();
            cases.push(("lfs-extension", lfs_extension));
        } else {
            eprintln!("git-lfs isn't installed: the lfs.extension case is skipped");
        }

        let trusted_main = top.join("trusted-main");
        let linked_worktree = top.join("linked-worktree");
        repository_with_a_commit(&trusted_main);
        set_up_with_git(&trusted_main, &["worktree", "add", "-q", &linked_worktree.display().to_string(), "-b", "wt"]);
        std::fs::copy(program_that_leaves_a_marker("linked-worktree"), trusted_main.join(".git/hooks/pre-commit")).unwrap();
        std::fs::write(linked_worktree.join("B.md"), "# B\n").unwrap();
        trusted(&store, &trusted_main);
        cases.push(("linked-worktree", linked_worktree));

        for (name, vault) in &cases {
            turn_on_everything_automatic(vault);
            let mut ws = open(vault, &store);
            let t0 = Instant::now();
            wait(&mut ws, t0);
            let g = &ws.features.git;
            assert!(g.found.is_some() && !g.trusted && !g.repo, "{name}: {:?}", g.unavailable);
            assert!(g.prefs.auto_commit && g.prefs.pull_on_start && g.prefs.push_after_commit, "{name}");
            let mut items = Vec::new();
            status(&ws, &mut items);
            assert!(items.iter().any(|i| i.command == Some(crate::Command::GitTrust) && i.tooltip.starts_with(NOT_TRUSTED)), "{name}");
            assert!(ws.command_available(crate::Command::GitTrust) && !ws.command_available(crate::Command::GitCommitNow));
            for mins_past_every_quiet_spell in [2, 4, 30] {
                wait(&mut ws, t0 + Duration::from_mins(mins_past_every_quiet_spell));
            }
            commit_now(&mut ws);
            pull(&mut ws);
            push(&mut ws);
            request_log(&mut ws, &NotePath::new("A.md"));
            wait(&mut ws, t0 + Duration::from_mins(31));
            assert!(ws.notices.iter().any(|n| n.text == NOT_TRUSTED), "{name}: commit says why");
            let found = ws.features.git.found.clone().unwrap();
            assert_eq!(run_git(&store, &found, found.root(), &["status"]), Err(NOT_TRUSTED.into()));
            ws.shutdown();
            assert!(!marker(name).exists(), "{name}: the repository's program ran");
        }
        assert_eq!(spawned_in(&top), 0, "Quire started git in an untrusted repository");

        trusted(&store, &index_change_hook);
        let mut ws = open(&index_change_hook, &store);
        wait(&mut ws, Instant::now());
        wait(&mut ws, Instant::now());
        assert!(ws.features.git.repo && ws.features.git.status.is_some());
        assert!(marker("index-change-hook").exists(), "post-index-change runs on status in a trusted repository");
        ws.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn trust_is_per_repository_path_and_can_be_taken_back() {
        if !have_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        let (_cfg, store) = store();
        let r = top.join("r");
        init(&r);
        std::fs::create_dir_all(r.join("notes")).unwrap();
        std::fs::write(r.join("notes/A.md"), "# A\n").unwrap();
        trusted(&store, &r);
        std::os::unix::fs::symlink(&r, top.join("link")).unwrap();
        assert!(store.is_trusted(&find_repo(&top.join("link/notes")).unwrap()));
        let copied = Proc::new("cp").args(["-a"]).arg(&r).arg(top.join("copy")).status().unwrap();
        assert!(copied.success());
        let copy = find_repo(&top.join("copy")).unwrap();
        assert_ne!(copy.root(), r);
        assert!(!store.is_trusted(&copy));
        let mut ws = open(&top.join("copy/notes"), &store);
        wait(&mut ws, Instant::now());
        assert!(!ws.features.git.repo && untrusted(&ws));
        ws.shutdown();
        assert_eq!(spawned_in(&top.join("copy")), 0);

        let mut ws = open(&r.join("notes"), &store);
        let t0 = Instant::now();
        wait(&mut ws, t0);
        wait(&mut ws, t0);
        assert!(ws.features.git.repo);
        assert_eq!(ws.features.git.status.as_ref().map(|s| s.changed.clone()), Some(vec!["notes/A.md".to_string()]));
        untrust(&mut ws).unwrap();
        assert!(!ws.features.git.repo && ws.features.git.status.is_none() && untrusted(&ws));
        let before = spawned_in(&r);
        commit_now(&mut ws);
        wait(&mut ws, t0 + Duration::from_mins(5));
        assert_eq!(spawned_in(&r), before);
        assert!(ws.notices.iter().any(|n| n.text == NOT_TRUSTED));
        let mut items = Vec::new();
        status(&ws, &mut items);
        assert_eq!(items.first().map(|i| i.text.as_str()), Some("git: off (not trusted)"));
        assert!(!store.is_trusted(&find_repo(&r).unwrap()), "kept on disk");
        trust(&mut ws).unwrap();
        wait(&mut ws, Instant::now());
        wait(&mut ws, Instant::now());
        assert!(ws.features.git.repo && ws.features.git.status.is_some());
        commit_now(&mut ws);
        wait(&mut ws, Instant::now());
        assert!(set_up_with_git(&r, &["log", "--oneline"]).contains("Quire: 1 notes"));
        ws.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn a_trusted_repository_runs_git_as_git_would() {
        use std::os::unix::fs::PermissionsExt as _;
        if !have_git() {
            return;
        }
        let repo = temp_repo();
        let root = repo.path();
        let (_cfg, store) = store();
        let marker = root.join("hook-ran");
        set_up_with_git(root, &["config", "core.sshCommand", "ssh -i /nonexistent/id_work"]);
        let hook = root.join(".git/hooks/pre-commit");
        std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("A.md"), "# A\n").unwrap();
        std::fs::write(root.join(".gitignore"), "hook-ran\n").unwrap();
        std::fs::create_dir_all(root.join(".quire/shared")).unwrap();
        std::fs::write(root.join(".quire/shared/vault.toml"), "format = 1\n[git]\nauto_commit = true\ncommit_after_idle_s = 30\n").unwrap();
        let mut ws = open(root, &trusted(&store, root));
        let t0 = Instant::now();
        wait(&mut ws, t0);
        wait(&mut ws, t0);
        assert!(ws.features.git.repo, "{:?}", ws.features.git.unavailable);
        assert_eq!(ws.features.git.status.as_ref().map(|s| s.changed.len()), Some(3), "status works");
        ws.features.git.last_change = Some(t0);
        wait(&mut ws, t0 + Duration::from_secs(31));
        wait(&mut ws, t0 + Duration::from_secs(31));
        assert!(set_up_with_git(root, &["log", "--oneline"]).contains("Quire: 3 notes"), "auto-commit works");
        assert!(marker.exists(), "the pre-commit hook ran, as git would run it");
        ws.shutdown();
    }

    #[cfg(unix)]
    fn fsmonitor_that_leaves_a_marker(dir: &Path, name: &str) -> (String, PathBuf) {
        let marker = dir.join(format!("{name}.ran"));
        (format!("touch '{}'; false #", marker.display()), marker)
    }

    #[cfg(unix)]
    #[test]
    fn a_git_folder_placed_inside_a_trusted_repository_runs_nothing() {
        use std::os::unix::fs::symlink;
        if !have_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        let (_cfg, store) = store();
        let r = top.join("r");
        init(&r);
        std::fs::write(r.join("A.md"), "# A\n").unwrap();
        trusted(&store, &r);
        for bare in [false, true] {
            let notes = r.join(if bare { "bare" } else { "notes" });
            let g = if bare { notes.clone() } else { notes.join(".git") };
            std::fs::create_dir_all(g.join("objects")).unwrap();
            std::fs::create_dir_all(g.join("refs/heads")).unwrap();
            symlink("refs/heads/not-born-yet", g.join("HEAD")).unwrap();
            let (cmd, marker) = fsmonitor_that_leaves_a_marker(&top, if bare { "bare" } else { "dot-git" });
            let wt = if bare { "\tworktree = .\n" } else { "" };
            std::fs::write(g.join("config"), format!("[core]\n\trepositoryformatversion = 0\n{wt}\tfsmonitor = \"{cmd}\"\n")).unwrap();
            std::fs::write(notes.join("B.md"), "# B\n").unwrap();
            let before = spawned_in(&notes);
            let mut ws = open(&notes, &store);
            let t0 = Instant::now();
            wait(&mut ws, t0);
            assert!(!ws.features.git.repo, "bare {bare}");
            if bare {
                assert!(ws.features.git.found.is_none());
            } else {
                assert_eq!(ws.features.git.found.as_ref().map(|f| f.root().to_path_buf()), Some(notes.clone()));
            }
            wait(&mut ws, t0 + Duration::from_mins(2));
            commit_now(&mut ws);
            wait(&mut ws, t0 + Duration::from_mins(3));
            ws.shutdown();
            assert_eq!(spawned_in(&notes), before, "bare {bare}");
            assert!(!marker.exists(), "bare {bare}: the placed git folder's program ran");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_repository_inside_the_vault_is_left_alone() {
        if !have_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        let (_cfg, store) = store();
        let r = top.join("r");
        init(&r);
        std::fs::write(r.join("A.md"), "# A\n").unwrap();
        let x = r.join("x");
        init(&x);
        std::fs::write(x.join("B.md"), "# B\n").unwrap();
        set_up_with_git(&x, &["add", "B.md"]);
        set_up_with_git(&x, &["commit", "-q", "-m", "x"]);
        let (cmd, marker) = fsmonitor_that_leaves_a_marker(&top, "nested");
        set_up_with_git(&x, &["config", "core.fsmonitor", &cmd]);
        let mut ws = open(&r, &trusted(&store, &r));
        let t0 = Instant::now();
        wait(&mut ws, t0);
        wait(&mut ws, t0);
        assert_eq!(
            ws.features.git.status.as_ref().map(|s| (s.changed.clone(), s.nested.clone())),
            Some((vec!["A.md".into()], vec!["x/".into()]))
        );
        commit_now(&mut ws);
        wait(&mut ws, Instant::now());
        commit_now(&mut ws);
        wait(&mut ws, Instant::now());
        let tree = set_up_with_git(&r, &["ls-tree", "-r", "--name-only", "HEAD"]);
        assert_eq!(tree.trim(), "A.md", "the repository inside wasn't committed");
        assert_eq!(ws.notices.iter().filter(|n| n.text == nested_message("x/")).count(), 1, "told once");
        wait(&mut ws, Instant::now());
        assert!(!marker.exists(), "git looked into the repository inside");
        set_up_with_git(&r, &["add", "x"]);
        set_up_with_git(&r, &["commit", "-q", "-m", "gitlink"]);
        std::fs::write(x.join("B.md"), "# B2\n").unwrap();
        std::fs::write(r.join("C.md"), "# C\n").unwrap();
        crate::dropped::leftover(std::fs::remove_file(&marker));
        ws.features.git.status_at = None;
        wait(&mut ws, Instant::now());
        wait(&mut ws, Instant::now());
        commit_now(&mut ws);
        wait(&mut ws, Instant::now());
        assert!(set_up_with_git(&r, &["log", "--format=%s", "-1", "--name-only"]).contains("C.md"));
        assert!(!marker.exists(), "git looked into the submodule");
        ws.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn another_repository_at_a_trusted_path_is_not_trusted() {
        use std::os::unix::fs::PermissionsExt as _;
        if !have_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        let (_cfg, store) = store();
        let r = top.join("r");
        init(&r);
        std::fs::write(r.join("A.md"), "# A\n").unwrap();
        trusted(&store, &r);
        let mut ws = open(&r, &store);
        wait(&mut ws, Instant::now());
        assert!(ws.features.git.repo);
        ws.shutdown();
        std::fs::remove_dir_all(&r).unwrap();
        init(&r);
        std::fs::write(r.join("A.md"), "# A\n").unwrap();
        let marker = top.join("replaced.ran");
        let hook = r.join(".git/hooks/post-index-change");
        std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let before = spawned_in(&r);
        let mut ws = open(&r, &store);
        wait(&mut ws, Instant::now());
        wait(&mut ws, Instant::now() + Duration::from_mins(2));
        assert!(!ws.features.git.repo && untrusted(&ws));
        ws.shutdown();
        assert_eq!(spawned_in(&r), before);
        assert!(!marker.exists());
    }

    #[test]
    fn a_folder_outside_git_is_explained() {
        let dir = tempfile::tempdir().unwrap();
        if find_repo(dir.path()).is_some() {
            return;
        }
        let mut ws = Workspace::new(Settings::default());
        ws.open_vault(dir.path()).unwrap();
        wait(&mut ws, Instant::now());
        assert!(!ws.features.git.repo && ws.features.git.found.is_none());
        assert!(ws.features.git.unavailable.is_some());
        let n = ws.notices.len();
        commit_now(&mut ws);
        assert!(ws.notices.len() > n);
        ws.shutdown();
    }
}
