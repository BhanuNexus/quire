// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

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
        shared_state: crate::vault_sync::SettingsSync::default(),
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
