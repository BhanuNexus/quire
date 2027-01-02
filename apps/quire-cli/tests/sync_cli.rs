// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const PASS: &str = "a long sync passphrase";

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for d in ["home", "config", "Dropbox", "A", "B"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        Self { dir }
    }

    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_quire-cli"));
        c.args(args)
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("QUIRE_SECRETS_FILE", self.path("config/secrets.toml"))
            .env("QUIRE_SYNC_PASSPHRASE", PASS)
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        let out = self.cmd(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        out
    }
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn files_still_there(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().to_string();
            if p.is_dir() {
                if !rel.starts_with(".quire") {
                    todo.push(p);
                }
            } else if let Ok(bytes) = std::fs::read(&p) {
                out.push((rel, bytes));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn join_watch_and_stop_with_sigterm_leaves_whole_files() {
    let env = Env::new();
    let (a, b, dropbox, key) = (env.path("A"), env.path("B"), env.path("Dropbox"), env.path("recovery.txt"));
    let a_s = a.to_str().unwrap();
    let enough_to_keep_a_pass_busy = "Lorem ipsum dolor sit amet, with words enough to make the note big.\n".repeat(400);
    for i in 0..120 {
        let folder = if i % 3 == 0 { "Work" } else { "Home" };
        std::fs::create_dir_all(a.join(folder)).unwrap();
        std::fs::write(a.join(format!("{folder}/Note {i}.md")), format!("# Note {i}\n{enough_to_keep_a_pass_busy}")).unwrap();
    }
    let out = env.run(&[
        "sync",
        "join",
        a_s,
        "--folder",
        dropbox.to_str().unwrap(),
        "--create",
        "--recovery-key-file",
        key.to_str().unwrap(),
        "--device",
        "laptop",
    ]);
    let recovery = std::fs::read_to_string(&key).unwrap();
    assert!(recovery.trim().len() > 20);
    assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
    let mut printed = text(&out);
    printed.push_str(&text(&env.run(&["sync", "once", a_s])));

    let b_s = b.to_str().unwrap();
    printed.push_str(&text(&env.run(&["sync", "join", b_s, "--folder", dropbox.to_str().unwrap(), "--device", "server"])));
    let status = text(&env.run(&["sync", "status", b_s]));
    assert!(
        status.contains("Syncs through folder") && status.contains("device “server”") && status.contains("Folders: everything"),
        "{status}"
    );
    printed.push_str(&status);

    let mut child = env.cmd(&["sync", "watch", b_s, "--poll", "5s"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let start = Instant::now();
    while files_still_there(&b).iter().filter(|(p, _)| Path::new(p).extension().is_some_and(|x| x.eq_ignore_ascii_case("md"))).count() < 3 {
        assert!(start.elapsed() < Duration::from_mins(2), "nothing arrived");
        std::thread::sleep(Duration::from_millis(20));
    }
    let killed = Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap();
    assert!(killed.success());
    let start = Instant::now();
    let exit = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(start.elapsed() < Duration::from_mins(2), "watch didn't stop");
        std::thread::sleep(Duration::from_millis(50));
    };
    let out = child.wait_with_output().unwrap();
    let said = text(&out);
    assert!(exit.success(), "{said}");
    assert!(said.contains("SIGTERM") && said.contains("Stopped."), "{said}");
    printed.push_str(&said);

    let theirs: std::collections::HashMap<String, Vec<u8>> = files_still_there(&a).into_iter().collect();
    let here = files_still_there(&b);
    assert!(!here.is_empty(), "{here:?}");
    for (p, bytes) in &here {
        assert!(Path::new(p).extension().is_none_or(|e| e != "tmp"), "a temporary file was left: {p}");
        assert_eq!(theirs.get(p), Some(bytes), "{p} is partial or wrong");
    }
    printed.push_str(&text(&env.run(&["sync", "once", b_s])));
    assert_eq!(files_still_there(&b).len(), files_still_there(&a).len());

    let c = env.path("C");
    std::fs::create_dir_all(&c).unwrap();
    let c_s = c.to_str().unwrap();
    printed.push_str(&text(&env.run(&["sync", "join", c_s, "--folder", dropbox.to_str().unwrap(), "--only", "Work"])));
    printed.push_str(&text(&env.run(&["sync", "once", c_s])));
    printed.push_str(&text(&env.run(&["sync", "once", c_s])));
    assert!(files_still_there(&c).iter().all(|(p, _)| p.starts_with("Work/")), "a device that holds only Work/");
    assert_eq!(files_still_there(&c).len(), 40);
    printed.push_str(&text(&env.run(&["sync", "once", a_s])));
    assert_eq!(files_still_there(&a).len(), 120, "nothing deleted on the full device");
    let status = text(&env.run(&["sync", "status", c_s]));
    assert!(status.contains("Folders: only Work/") && status.contains("80 outside the selection"), "{status}");

    assert!(!printed.contains(PASS), "the passphrase was printed");
    assert!(!printed.contains(recovery.trim()), "the recovery key was printed");
    let config = std::fs::read_to_string(a.join(".quire/sync/config.json")).unwrap();
    assert!(!config.contains(recovery.trim()) && !config.contains(PASS));
}

#[test]
fn one_process_syncs_a_vault_others_refuse_or_wait_and_take_over() {
    let env = Env::new();
    let (a, dropbox, key) = (env.path("A"), env.path("Dropbox"), env.path("recovery.txt"));
    let a_s = a.to_str().unwrap();
    std::fs::create_dir_all(a.join("Work")).unwrap();
    std::fs::write(a.join("Work/Plan.md"), "# Plan\n").unwrap();
    std::fs::write(a.join("Home.md"), "# Home\n").unwrap();
    env.run(&["sync", "join", a_s, "--folder", dropbox.to_str().unwrap(), "--create", "--recovery-key-file", key.to_str().unwrap()]);
    let busy = "Quire is already syncing this vault (the app or `quire-cli serve`)";
    let stop = |child: &mut std::process::Child| {
        assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_mins(1), "watch didn't stop");
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    let mut first = env.cmd(&["sync", "watch", a_s, "--poll", "5s"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let start = Instant::now();
    while !a.join(".quire/sync/last.json").exists() {
        assert!(start.elapsed() < Duration::from_mins(1), "the first watch never synced");
        std::thread::sleep(Duration::from_millis(50));
    }
    let once = env.cmd(&["sync", "once", a_s]).output().unwrap();
    assert!(!once.status.success() && text(&once).contains(busy), "{}", text(&once));
    let scope = env.cmd(&["sync", "scope", a_s, "--only", "Work"]).output().unwrap();
    assert!(!scope.status.success() && text(&scope).contains(busy) && text(&scope).contains("Stop it first"), "{}", text(&scope));
    assert!(text(&env.run(&["sync", "status", a_s])).contains("Folders: everything"), "nothing changed");

    let mut second = env.cmd(&["sync", "watch", a_s, "--poll", "5s"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let said = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let readers: Vec<_> = [
        second.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
        second.stderr.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|r| {
        let said = std::sync::Arc::clone(&said);
        std::thread::spawn(move || {
            for line in std::io::BufRead::lines(std::io::BufReader::new(r)).map_while(Result::ok) {
                let mut s = said.lock().unwrap();
                s.push_str(&line);
                s.push('\n');
            }
        })
    })
    .collect();
    let wait_said = |what: &str, ok: &dyn Fn(&str) -> bool| {
        let start = Instant::now();
        while !ok(&said.lock().unwrap()) {
            assert!(start.elapsed() < Duration::from_mins(2), "timed out waiting for {what}: {}", said.lock().unwrap());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait_said("the second watch to be turned away", &|s| s.contains(&format!("Waiting: {busy}")));
    stop(&mut first);
    wait_said("the second watch to take over", &|s| s.contains("Synced"));
    std::fs::write(a.join("Later.md"), "# Later\n").unwrap();
    wait_said("the change made after the takeover", &|s| s.contains("Synced: received 0, sent 1"));
    stop(&mut second);
    for r in readers {
        r.join().unwrap();
    }
    let said = said.lock().unwrap().clone();
    assert!(said.contains(&format!("Waiting: {busy}")), "{said}");
    assert!(said.contains("Synced"), "the second watch never took over: {said}");

    let out = text(&env.run(&["sync", "scope", a_s, "--only", "Work"]));
    assert!(out.contains("This device now syncs only Work/") && out.contains("stay on this disk"), "{out}");
    let out = text(&env.run(&["sync", "scope", a_s, "--all"]));
    assert!(out.contains("now syncs everything") && out.contains("Notes now included are fetched"), "{out}");
    env.run(&["sync", "once", a_s]);
}

use std::os::unix::fs::PermissionsExt as _;

#[test]
fn s3_and_webdav_from_the_command_line() {
    use quire_sync::remote::mock::{Kind, MockServer};
    let s3 = MockServer::start(Kind::S3 {
        bucket: "notes".into(),
        access_key: "AKIDCLI".into(),
        secret_key: "S3-SECRET-xyz".into(),
        region: "us-east-1".into(),
    });
    let dav = MockServer::start(Kind::WebDav { user: "asha".into(), password: "DAV-PASSWORD-xyz".into() });
    let env = Env::new();
    std::fs::write(env.path("A/Plan.md"), "# Plan\n").unwrap();
    let a = env.path("A").display().to_string();
    let b = env.path("B").display().to_string();
    let rk = env.path("rk.txt").display().to_string();
    let s3_args = ["--s3", &s3.origin(), "--bucket", "notes", "--region", "us-east-1", "--prefix", "q", "--access-key-id", "AKIDCLI"];
    let with_s3 = |args: &[&str]| {
        let mut c = env.cmd(args);
        c.env("QUIRE_S3_SECRET_ACCESS_KEY", "S3-SECRET-xyz");
        c.output().unwrap()
    };
    let mut c = env.cmd(&[&["sync", "test", &a][..], &s3_args[..]].concat());
    c.env("QUIRE_S3_SECRET_ACCESS_KEY", "wrong");
    let bad = c.output().unwrap();
    assert!(!bad.status.success() && text(&bad).contains("secret access key is wrong"), "before anything is set up: {}", text(&bad));
    let ok = with_s3(&[&["sync", "test", &a][..], &s3_args[..]].concat());
    assert!(ok.status.success() && text(&ok).contains("conditional writes supported"), "{}", text(&ok));
    let created = with_s3(&[&["sync", "join", &a, "--create", "--recovery-key-file", &rk][..], &s3_args[..]].concat());
    assert!(created.status.success(), "{}", text(&created));
    env.run(&["sync", "once", &a]);
    let joined = with_s3(&[&["sync", "join", &b][..], &s3_args[..]].concat());
    assert!(joined.status.success(), "{}", text(&joined));
    env.run(&["sync", "once", &b]);
    assert_eq!(std::fs::read_to_string(env.path("B/Plan.md")).unwrap(), "# Plan\n");
    let status = text(&env.run(&["sync", "status", &b]));
    assert!(status.contains("Syncs through S3 bucket notes/q at http://127.0.0.1"), "{status}");
    let rk2 = env.path("rk2.txt").display().to_string();
    let url = dav.dav_url();
    let dav_args = ["--webdav", url.as_str(), "--user", "asha"];
    let mv = |vault: &str, extra: &[&str]| {
        let mut c = env.cmd(&[&["sync", "move", vault][..], &dav_args[..], extra].concat());
        c.env("QUIRE_WEBDAV_PASSWORD", "DAV-PASSWORD-xyz");
        c.output().unwrap()
    };
    let moved = mv(&a, &["--recovery-key-file", &rk2]);
    assert!(moved.status.success(), "{}", text(&moved));
    assert!(text(&moved).contains("now syncs through WebDAV folder"), "{}", text(&moved));
    env.run(&["sync", "once", &a]);
    let mut c = env.cmd(&[&["sync", "credentials", &a][..], &["--user", "asha"][..]].concat());
    c.env("QUIRE_WEBDAV_PASSWORD", "DAV-PASSWORD-xyz");
    let creds = c.output().unwrap();
    assert!(creds.status.success() && text(&creds).contains("Saved them on this computer"), "{}", text(&creds));
    let all_output = [&bad, &ok, &created, &joined, &moved, &creds].iter().map(|o| text(o)).collect::<String>() + &status;
    let in_vault: String = ["A/.quire/sync/config.json", "B/.quire/sync/config.json"]
        .iter()
        .filter_map(|p| std::fs::read_to_string(env.path(p)).ok())
        .collect();
    for (i, secret) in ["S3-SECRET-xyz", "DAV-PASSWORD-xyz", PASS].into_iter().enumerate() {
        assert!(!all_output.contains(secret) && !in_vault.contains(secret), "secret {i} leaked");
    }
    let mut c = env.cmd(&[&["sync", "test", &a][..], &s3_args[..]].concat());
    c.env("AWS_SECRET_ACCESS_KEY", "S3-SECRET-xyz").env_remove("QUIRE_S3_SECRET_ACCESS_KEY");
    let aws = c.output().unwrap();
    assert!(
        aws.status.success() && text(&aws).contains("Using AWS_SECRET_ACCESS_KEY from the environment"),
        "the AWS variables are taken only with a note saying so: {}",
        text(&aws)
    );
    let with_login = url.replace("http://", "http://asha:DAV-PASSWORD-xyz@");
    let mut c = env.cmd(&["sync", "test", &a, "--webdav", &with_login, "--user", "asha"]);
    c.env("QUIRE_WEBDAV_PASSWORD", "DAV-PASSWORD-xyz");
    let login = c.output().unwrap();
    assert!(!login.status.success() && text(&login).contains("own fields"), "{}", text(&login));
    assert!(!text(&login).contains("DAV-PASSWORD-xyz"), "a login in the address is never repeated back");
    let space = |v: &str| std::fs::read_to_string(env.path(&format!("{v}/.quire/sync/config.json"))).unwrap();
    let before = space("A");
    let nowhere = env.path("missing/rk.txt").display().to_string();
    let refused = mv(&a, &["--recovery-key-file", &nowhere]);
    assert!(!refused.status.success() && text(&refused).contains("can't write the recovery key"), "{}", text(&refused));
    assert_eq!(space("A"), before, "a recovery key that can't be written stops the move before it starts");
}

#[test]
fn devices_compaction_and_removing_a_device_from_the_command_line() {
    let env = Env::new();
    std::fs::write(env.path("A/Plan.md"), "# Plan\n").unwrap();
    let (a, b) = (env.path("A").display().to_string(), env.path("B").display().to_string());
    let dropbox = env.path("Dropbox").display().to_string();
    let rk = env.path("rk.txt").display().to_string();
    env.run(&["sync", "join", &a, "--folder", &dropbox, "--create", "--recovery-key-file", &rk, "--device", "laptop"]);
    env.run(&["sync", "once", &a]);
    env.run(&["sync", "join", &b, "--folder", &dropbox, "--device", "phone"]);
    env.run(&["sync", "once", &b]);
    env.run(&["sync", "once", &a]);
    let listed = text(&env.run(&["sync", "devices", &a]));
    assert!(listed.contains("laptop") && listed.contains("phone") && listed.contains("this device"), "{listed}");
    assert!(listed.contains("Vault key 0"), "{listed}");
    let versions_compaction_always_keeps = 10;
    for i in 0..versions_compaction_always_keeps + 3 {
        std::fs::write(env.path("A/Plan.md"), format!("# Plan\n{i}\n")).unwrap();
        env.run(&["sync", "once", &a]);
    }
    let said = text(&env.run(&["sync", "compact", &a, "--force", "--keep-days", "0"]));
    assert!(said.starts_with("Folded"), "{said}");
    let phone = listed.lines().find(|l| l.contains("phone")).unwrap().split_whitespace().next().unwrap().to_string();
    let rk2 = env.path("rk2.txt").display().to_string();
    let mut c = env.cmd(&["sync", "remove-device", &a, &phone, "--recovery-key-file", &rk2]);
    c.env("QUIRE_SYNC_PASSPHRASE", "a brand new passphrase");
    let out = c.output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let key = std::fs::read_to_string(&rk2).unwrap();
    assert!(!text(&out).contains(key.trim()), "the recovery key isn't printed");
    assert!(text(&out).contains("Removed"), "{}", text(&out));
    env.run(&["sync", "once", &a]);
    let listed = text(&env.run(&["sync", "devices", &a]));
    assert!(listed.lines().any(|l| l.contains(&phone) && l.contains("removed")), "{listed}");
    assert!(listed.contains("Vault key 1"), "{listed}");
}

#[test]
fn sync_settings_quire_cant_read_are_refused_until_sync_is_set_up_again() {
    let env = Env::new();
    let note = env.path("A/Plan.md");
    std::fs::write(&note, "# Plan\n").unwrap();
    let config = env.path("A/.quire/sync/config.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, r#"{"server":"","folder":"/gone","space":"ab","device":"cd","device_name":"laptop"}"#).unwrap();
    let a = env.path("A").display().to_string();
    for command in ["once", "status", "watch", "devices"] {
        let out = env.cmd(&["sync", command, &a]).output().unwrap();
        assert!(!out.status.success() && text(&out).contains("set sync up again"), "{command}: {}", text(&out));
    }
    let (dropbox, rk) = (env.path("Dropbox").display().to_string(), env.path("rk.txt").display().to_string());
    env.run(&["sync", "join", &a, "--folder", &dropbox, "--create", "--recovery-key-file", &rk, "--device", "laptop"]);
    env.run(&["sync", "once", &a]);
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "# Plan\n");
}
