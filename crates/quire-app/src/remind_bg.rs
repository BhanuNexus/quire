// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![expect(
    clippy::disallowed_methods,
    reason = "this module installs reminder jobs with the system's own scheduler (systemd, cron, launchd, Task Scheduler), on the person's request"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use quire_base::dates::{self, DateTime};
use quire_plan::reminders::{self, Reminder};
use serde::{Deserialize, Serialize};

const FIRED_ENTRIES_KEPT_DAYS: i64 = 30;
const FIRED_LOG_FORMAT: u32 = 1;
const FIRED_LOGS_FOLDER: &str = "reminders";
const SHOWN_AT_FORMAT: &str = "%Y-%m-%d %H:%M";
const FIRST_MACOS_USER_ID: u32 = 501;
const FNV_1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_1A_PRIME: u64 = 0x0100_0000_01b3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiredLog {
    #[serde(default = "first_format")]
    pub format: u32,
    #[serde(default)]
    pub vault: String,
    #[serde(default)]
    pub fired: BTreeMap<String, String>,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    pub fresh: bool,
    #[serde(skip)]
    pub damaged_copy: Option<PathBuf>,
    #[serde(skip)]
    must_not_be_replaced: Option<String>,
}

const fn first_format() -> u32 {
    FIRED_LOG_FORMAT
}

pub fn vault_key(vault: &Path) -> String {
    let canon = vault.canonicalize().unwrap_or_else(|_| vault.to_path_buf());
    let mut hash = FNV_1A_OFFSET_BASIS;
    for b in canon.to_string_lossy().bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_1A_PRIME);
    }
    format!("{:08x}", hash >> 32)
}

impl FiredLog {
    pub fn load_in(config: &Path, vault: &Path) -> Self {
        let path = config.join(FIRED_LOGS_FOLDER).join(format!("{}.json", vault_key(vault)));
        let mut log = match std::fs::read(&path) {
            Ok(stored) => Self::from_stored(&stored, &path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self { fresh: true, ..Self::default() },
            Err(e) => Self { must_not_be_replaced: Some(format!("couldn't read {}: {e}", path.display())), ..Self::default() },
        };
        log.format = FIRED_LOG_FORMAT;
        log.vault = vault.display().to_string();
        log.path = Some(path);
        log
    }

    fn from_stored(stored: &[u8], path: &Path) -> Self {
        let json = serde_json::from_slice::<serde_json::Value>(stored).unwrap_or_default();
        let is_newer = json["format"].as_u64().is_some_and(|format| format > u64::from(FIRED_LOG_FORMAT));
        let log = serde_json::from_value::<Self>(json);
        if is_newer {
            let why = format!("{} was written by a newer Quire; update this one to show reminders", path.display());
            return Self { must_not_be_replaced: Some(why), ..log.unwrap_or_default() };
        }
        log.unwrap_or_else(|_| {
            let damaged_copy = crate::atomic::keep_unreadable(path);
            let must_not_be_replaced =
                damaged_copy.is_none().then(|| format!("{} is damaged, and a copy of it couldn't be kept", path.display()));
            Self { damaged_copy, must_not_be_replaced, ..Self::default() }
        })
    }

    pub fn load(vault: &Path) -> Self {
        match crate::settings::config_dir().filter(|_| !cfg!(test)) {
            Some(c) => Self::load_in(&c, vault),
            None => Self::default(),
        }
    }

    pub fn has(&self, r: &Reminder) -> bool {
        self.fired.contains_key(&r.key())
    }

    pub fn record(&mut self, r: &Reminder, now: DateTime) {
        self.fired.insert(r.key(), dates::fmt_naive(now, SHOWN_AT_FORMAT));
    }

    pub fn save(&mut self, now: DateTime) -> std::io::Result<()> {
        if let Some(why) = &self.must_not_be_replaced {
            return Err(std::io::Error::other(why.clone()));
        }
        let floor = dates::fmt_naive(dates::plus_days_dt(now, -FIRED_ENTRIES_KEPT_DAYS), SHOWN_AT_FORMAT);
        self.fired.retain(|_, at| *at >= floor);
        let Some(p) = &self.path else { return Ok(()) };
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        quire_base::fs::write_atomic(p, text.as_bytes(), quire_base::fs::Options::STATE)
    }
}

pub fn vault_reminders(vault: &quire_vault::Vault) -> Vec<Reminder> {
    let mut tasks = Vec::new();
    for p in vault.notes().unwrap_or_default() {
        let Ok(text) = vault.read(&p) else { continue };
        if !text.contains('⏰') && !text.contains("[remind::") {
            continue;
        }
        let ex = quire_markdown::extract::extract(&text);
        tasks.extend(ex.tasks.into_iter().map(|t| (p.as_str().to_string(), t)));
    }
    reminders::schedule(tasks.iter().map(|(p, t)| (p.as_str(), t)))
}

pub fn take_due(all: &[Reminder], log: &mut FiredLog, now: DateTime) -> Vec<Reminder> {
    let floor = dates::plus_days_dt(now, -reminders::MISSED_DAYS);
    let due: Vec<Reminder> = all.iter().filter(|r| r.at <= now && r.at > floor && !log.has(r)).cloned().collect();
    for r in &due {
        log.record(r, now);
    }
    if log.fresh {
        log.fresh = false;
        return Vec::new();
    }
    due
}

pub fn lock_in(config: &Path, vault: &Path) -> Option<std::fs::File> {
    let dir = config.join(FIRED_LOGS_FOLDER);
    std::fs::create_dir_all(&dir).ok()?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!("{}.lock", vault_key(vault))))
        .ok()?;
    f.lock().ok()?;
    Some(f)
}

pub fn lock(vault: &Path) -> Option<std::fs::File> {
    crate::settings::config_dir().filter(|_| !cfg!(test)).and_then(|c| lock_in(&c, vault))
}

pub fn not_yet_shown(vault: Option<&Path>, due: Vec<Reminder>, now: DateTime) -> Vec<Reminder> {
    let Some(vault) = vault.filter(|_| !due.is_empty()) else { return due };
    let _lock = lock(vault);
    let mut log = FiredLog::load(vault);
    claim(&mut log, due, now)
}

fn claim(log: &mut FiredLog, due: Vec<Reminder>, now: DateTime) -> Vec<Reminder> {
    let due: Vec<Reminder> = due.into_iter().filter(|r| !log.has(r)).collect();
    for r in &due {
        log.record(r, now);
    }
    if !due.is_empty() {
        #[expect(clippy::let_underscore_must_use, reason = "they are shown either way; the scheduled job may show them once more")]
        let _ = log.save(now);
    }
    due
}

pub fn notify(r: &Reminder) {
    if cfg!(test) || std::env::var_os("QUIRE_NO_NOTIFICATIONS").is_some() {
        return;
    }
    let note = r.path.trim_end_matches(".md");
    #[expect(clippy::let_underscore_must_use, reason = "the command has printed the reminder, and has nowhere else to say it")]
    let _ = notify_rust::Notification::new().summary("Quire reminder").body(&format!("{}\n{note}", r.text)).appname("Quire").show();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    SystemdUser,
    Cron,
    LaunchAgent,
    TaskScheduler,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::SystemdUser => "a systemd user timer",
            Self::Cron => "a line in your crontab",
            Self::LaunchAgent => "a LaunchAgent",
            Self::TaskScheduler => "a Task Scheduler task",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub files: Vec<(PathBuf, String)>,
    pub commands: Vec<Vec<String>>,
    pub cron_line: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Env {
    pub home: PathBuf,
    pub systemd_dir: PathBuf,
    pub uid: Option<u32>,
    pub tz: Option<String>,
}

impl Env {
    pub fn current() -> Option<Self> {
        let home = directories::BaseDirs::new()?.home_dir().to_path_buf();
        let xdg =
            std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".config"));
        let uid = Command::new("id").arg("-u").output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok());
        let tz = std::env::var("TZ").ok().filter(|t| !t.trim().is_empty() && !t.contains(['\n', '\'', '"', '%', '$', ' ']));
        Some(Self { systemd_dir: xdg.join("systemd").join("user"), home, uid, tz })
    }
}

fn path_text(p: &Path) -> String {
    p.display().to_string()
}

fn systemd_quote(p: &str) -> String {
    let mut out = String::from('"');
    for c in p.chars() {
        match c {
            '\\' | '"' => {
                out.push('\\');
                out.push(c);
            }
            '%' | '$' => {
                out.push(c);
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn cron_quote(p: &str) -> String {
    format!("'{}'", p.replace('\'', "'\\''").replace('%', "\\%"))
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn job_name(backend: Backend, vault: &Path) -> String {
    let k = vault_key(vault);
    match backend {
        Backend::SystemdUser => format!("quire-remind-{k}"),
        Backend::Cron => format!("quire-remind {k}"),
        Backend::LaunchAgent => format!("dev.quire.remind.{k}"),
        Backend::TaskScheduler => format!("Quire Remind {k}"),
    }
}

pub fn unsafe_path(backend: Backend, p: &str) -> Option<String> {
    if p.chars().any(char::is_control) {
        return Some(format!("{}: the path contains a line break or another control character", p.escape_debug()));
    }
    if backend == Backend::TaskScheduler && p.contains('"') {
        return Some(format!("{p}: the path contains a double quote"));
    }
    None
}

pub fn plan_install(backend: Backend, cli: &Path, vault: &Path, env: &Env) -> Result<Plan, String> {
    let name = job_name(backend, vault);
    let (cli_s, vault_s) = (path_text(cli), path_text(vault));
    for p in [&cli_s, &vault_s] {
        if let Some(why) = unsafe_path(backend, p) {
            return Err(format!("Reminders can't be scheduled for this vault: {why}."));
        }
    }
    Ok(match backend {
        Backend::SystemdUser => {
            let service = format!(
                "# Written by Quire (Settings → Planning → Remind me even when Quire is closed).\n\
                 [Unit]\nDescription=Quire reminders for {}\n\n\
                 [Service]\nType=oneshot\n{}ExecStart={} remind {}\n",
                vault.file_name().map_or_else(|| "a vault".to_string(), |n| n.to_string_lossy().replace('\\', "\\\\").replace('%', "%%")),
                env.tz.as_ref().map_or_default(|t| format!("Environment=TZ={t}\n")),
                systemd_quote(&cli_s),
                systemd_quote(&vault_s)
            );
            let timer = "# Written by Quire (Settings → Planning → Remind me even when Quire is closed).\n\
                 [Unit]\nDescription=Quire reminders every minute\n\n\
                 [Timer]\nOnCalendar=*-*-* *:*:00\nAccuracySec=5s\nPersistent=false\n\n\
                 [Install]\nWantedBy=timers.target\n"
                .to_string();
            Plan {
                files: vec![
                    (env.systemd_dir.join(format!("{name}.service")), service),
                    (env.systemd_dir.join(format!("{name}.timer")), timer),
                ],
                commands: vec![
                    vec!["systemctl".into(), "--user".into(), "daemon-reload".into()],
                    vec!["systemctl".into(), "--user".into(), "enable".into(), "--now".into(), format!("{name}.timer")],
                ],
                cron_line: None,
            }
        }
        Backend::Cron => {
            let mut env_vars = env.uid.map_or_default(|u| format!("DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{u}/bus "));
            if let Some(t) = &env.tz {
                env_vars = format!("TZ={t} {env_vars}");
            }
            let line = format!("* * * * * {env_vars}{} remind {} >/dev/null 2>&1 # {name}", cron_quote(&cli_s), cron_quote(&vault_s));
            Plan { files: Vec::new(), commands: vec![vec!["crontab".into(), "-".into()]], cron_line: Some(line) }
        }
        Backend::LaunchAgent => {
            let plist = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <!-- Written by Quire (Settings → Planning → Remind me even when Quire is closed). -->\n\
                 <plist version=\"1.0\">\n<dict>\n\
                 \t<key>Label</key>\n\t<string>{name}</string>\n\
                 \t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{}</string>\n\t\t<string>remind</string>\n\t\t<string>{}</string>\n\t</array>\n\
                 \t<key>StartInterval</key>\n\t<integer>60</integer>\n\
                 \t<key>RunAtLoad</key>\n\t<true/>\n\
                 \t<key>ProcessType</key>\n\t<string>Background</string>\n\
                 </dict>\n</plist>\n",
                escape_xml(&cli_s),
                escape_xml(&vault_s)
            );
            let path = env.home.join("Library").join("LaunchAgents").join(format!("{name}.plist"));
            let domain = format!("gui/{}", env.uid.unwrap_or(FIRST_MACOS_USER_ID));
            Plan {
                commands: vec![vec!["launchctl".into(), "bootstrap".into(), domain, path_text(&path)]],
                files: vec![(path, plist)],
                cron_line: None,
            }
        }
        Backend::TaskScheduler => {
            let run = format!("\"{cli_s}\" remind \"{vault_s}\"");
            Plan {
                files: Vec::new(),
                commands: vec![vec![
                    "schtasks".into(),
                    "/Create".into(),
                    "/F".into(),
                    "/SC".into(),
                    "MINUTE".into(),
                    "/MO".into(),
                    "1".into(),
                    "/TN".into(),
                    name,
                    "/TR".into(),
                    run,
                ]],
                cron_line: None,
            }
        }
    })
}

pub fn plan_uninstall(backend: Backend, vault: &Path, env: &Env) -> Plan {
    let name = job_name(backend, vault);
    match backend {
        Backend::SystemdUser => Plan {
            files: vec![
                (env.systemd_dir.join(format!("{name}.service")), String::new()),
                (env.systemd_dir.join(format!("{name}.timer")), String::new()),
            ],
            commands: vec![
                vec!["systemctl".into(), "--user".into(), "disable".into(), "--now".into(), format!("{name}.timer")],
                vec!["systemctl".into(), "--user".into(), "daemon-reload".into()],
            ],
            cron_line: None,
        },
        Backend::Cron => {
            Plan { files: Vec::new(), commands: vec![vec!["crontab".into(), "-".into()]], cron_line: Some(format!("# {name}")) }
        }
        Backend::LaunchAgent => {
            let path = env.home.join("Library").join("LaunchAgents").join(format!("{name}.plist"));
            let domain = format!("gui/{}", env.uid.unwrap_or(FIRST_MACOS_USER_ID));
            Plan {
                commands: vec![vec!["launchctl".into(), "bootout".into(), domain, path_text(&path)]],
                files: vec![(path, String::new())],
                cron_line: None,
            }
        }
        Backend::TaskScheduler => Plan {
            files: Vec::new(),
            commands: vec![vec!["schtasks".into(), "/Delete".into(), "/F".into(), "/TN".into(), name]],
            cron_line: None,
        },
    }
}

pub fn edit_crontab(current: &str, line: Option<&str>, marker: &str) -> String {
    let mut lines: Vec<&str> = current.lines().filter(|l| !l.trim_end().ends_with(marker)).collect();
    if let Some(l) = line {
        lines.push(l);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn succeeds(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

pub fn detect() -> Backend {
    if cfg!(target_os = "macos") {
        Backend::LaunchAgent
    } else if cfg!(windows) {
        Backend::TaskScheduler
    } else if succeeds("systemctl", &["--user", "show-environment"]) {
        Backend::SystemdUser
    } else {
        Backend::Cron
    }
}

pub fn find_cli() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "quire-cli.exe" } else { "quire-cli" };
    if let Some(p) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join(exe))).filter(|p| p.is_file()) {
        return Some(p);
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(exe)).find(|p| p.is_file()))
}

fn run(cmd: &[String], stdin: Option<&str>) -> Result<String, String> {
    let (prog, args) = cmd.split_first().ok_or("no command")?;
    let mut c = Command::new(prog);
    c.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = c.spawn().map_err(|e| format!("{prog} couldn't run: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        use std::io::Write as _;
        pipe.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("{} failed: {}", cmd.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

fn crontab() -> String {
    run(&["crontab".into(), "-l".into()], None).unwrap_or_default()
}

pub fn installed(backend: Backend, vault: &Path, env: &Env) -> bool {
    let name = job_name(backend, vault);
    match backend {
        Backend::Cron => crontab().lines().any(|l| l.trim_end().ends_with(&format!("# {name}"))),
        Backend::TaskScheduler => succeeds("schtasks", &["/Query", "/TN", &name]),
        _ => plan_install(backend, Path::new("quire-cli"), vault, env).is_ok_and(|p| p.files.iter().all(|(p, _)| p.is_file())),
    }
}

pub fn install(backend: Backend, cli: &Path, vault: &Path, env: &Env) -> Result<Plan, String> {
    let plan = plan_install(backend, cli, vault, env)?;
    for (p, text) in &plan.files {
        quire_base::fs::write_atomic(p, text.as_bytes(), quire_base::fs::Options::STATE)
            .map_err(|e| format!("{} couldn't be written: {e}", p.display()))?;
    }
    for cmd in &plan.commands {
        if backend == Backend::Cron {
            let marker = format!("# {}", job_name(backend, vault));
            run(cmd, Some(&edit_crontab(&crontab(), plan.cron_line.as_deref(), &marker)))?;
        } else {
            run(cmd, None)?;
        }
    }
    Ok(plan)
}

pub fn uninstall(backend: Backend, vault: &Path, env: &Env) -> Result<Plan, String> {
    let plan = plan_uninstall(backend, vault, env);
    let mut errors = Vec::new();
    for cmd in &plan.commands {
        let r = if backend == Backend::Cron {
            run(cmd, Some(&edit_crontab(&crontab(), None, plan.cron_line.as_deref().unwrap_or("# quire-remind"))))
        } else {
            run(cmd, None)
        };
        if let Err(e) = r {
            errors.push(e);
        }
    }
    for (p, _) in &plan.files {
        if p.exists() {
            std::fs::remove_file(p).map_err(|e| format!("{} couldn't be removed: {e}", p.display()))?;
        }
    }
    if backend == Backend::SystemdUser {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "the timer is disabled and its files are gone; systemd reads that at its next start"
        )]
        let _ = run(&["systemctl".into(), "--user".into(), "daemon-reload".into()], None);
    }
    match backend {
        Backend::TaskScheduler | Backend::Cron if !errors.is_empty() => Err(errors.join("; ")),
        _ => Ok(plan),
    }
}

pub fn describe(backend: Backend, plan: &Plan) -> Vec<String> {
    let mut out = vec![format!("Uses {}.", backend.label())];
    for (p, _) in &plan.files {
        out.push(format!("File: {}", p.display()));
    }
    if let Some(l) = &plan.cron_line {
        out.push(format!("Crontab line: {l}"));
    }
    for c in &plan.commands {
        if c.first().map(String::as_str) != Some("crontab") {
            out.push(format!("Runs: {}", c.join(" ")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env { home: PathBuf::from("/home/ada"), systemd_dir: PathBuf::from("/home/ada/.config/systemd/user"), uid: Some(1000), tz: None }
    }

    fn at(s: &str) -> DateTime {
        reminders::parse_at(s).unwrap()
    }

    #[test]
    fn job_files_and_commands() {
        let (cli, vault) = (Path::new("/opt/Quire/quire-cli"), Path::new("/home/ada/My Notes"));
        let k = vault_key(vault);
        assert_eq!(k.len(), 8);
        let p = plan_install(Backend::SystemdUser, cli, vault, &env()).unwrap();
        assert_eq!(p.files[0].0, PathBuf::from(format!("/home/ada/.config/systemd/user/quire-remind-{k}.service")));
        assert!(p.files[0].1.contains("ExecStart=\"/opt/Quire/quire-cli\" remind \"/home/ada/My Notes\"\n"), "{}", p.files[0].1);
        assert!(p.files[1].1.contains("OnCalendar=*-*-* *:*:00") && p.files[1].1.contains("WantedBy=timers.target"));
        assert_eq!(p.commands[1], ["systemctl", "--user", "enable", "--now", &format!("quire-remind-{k}.timer")]);
        let u = plan_uninstall(Backend::SystemdUser, vault, &env());
        assert_eq!(u.commands[0], ["systemctl", "--user", "disable", "--now", &format!("quire-remind-{k}.timer")]);
        assert_eq!(u.files.len(), 2);

        let c = plan_install(Backend::Cron, cli, vault, &env()).unwrap();
        let line = c.cron_line.unwrap();
        assert_eq!(
            line,
            format!(
                "* * * * * DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus '/opt/Quire/quire-cli' remind '/home/ada/My Notes' >/dev/null 2>&1 # quire-remind {k}"
            )
        );

        let tz = Env { tz: Some("Asia/Kolkata".into()), ..env() };
        assert!(
            plan_install(Backend::Cron, cli, vault, &tz)
                .unwrap()
                .cron_line
                .unwrap()
                .starts_with("* * * * * TZ=Asia/Kolkata DBUS_SESSION_BUS_ADDRESS=")
        );
        assert!(
            plan_install(Backend::SystemdUser, cli, vault, &tz).unwrap().files[0].1.contains("Environment=TZ=Asia/Kolkata\nExecStart=")
        );
        let l = plan_install(
            Backend::LaunchAgent,
            Path::new("/Applications/Quire.app/Contents/MacOS/quire-cli"),
            Path::new("/Users/ada/A&B"),
            &env(),
        )
        .unwrap();
        assert!(l.files[0].0.ends_with(format!("Library/LaunchAgents/dev.quire.remind.{}.plist", vault_key(Path::new("/Users/ada/A&B")))));
        assert!(l.files[0].1.contains("<string>/Users/ada/A&amp;B</string>") && l.files[0].1.contains("<integer>60</integer>"));
        assert_eq!(l.commands[0][..3], ["launchctl", "bootstrap", "gui/1000"]);

        let w = plan_install(
            Backend::TaskScheduler,
            Path::new(r"C:\Program Files\Quire\quire-cli.exe"),
            Path::new(r"C:\Users\ada\Notes"),
            &env(),
        )
        .unwrap();
        assert_eq!(w.commands[0][..7], ["schtasks", "/Create", "/F", "/SC", "MINUTE", "/MO", "1"]);
        assert_eq!(w.commands[0][10], r#""C:\Program Files\Quire\quire-cli.exe" remind "C:\Users\ada\Notes""#);
        assert_eq!(systemd_quote("/a b/50%$x\"y"), r#""/a b/50%%$$x\"y""#);
        assert_eq!(cron_quote("/it's/100%"), r"'/it'\''s/100\%'");
        let wu = plan_uninstall(Backend::TaskScheduler, Path::new(r"C:\Users\ada\Notes"), &env());
        assert_eq!(wu.commands[0][..4], ["schtasks", "/Delete", "/F", "/TN"]);
        #[cfg(unix)]
        assert!(describe(Backend::SystemdUser, &p).iter().any(|l| l.starts_with("File: /home/ada/.config/systemd/user/quire-remind-")));
    }

    #[test]
    fn a_folder_name_cant_add_a_line_to_a_job_file() {
        let cli = Path::new("/opt/Quire/quire-cli");
        for bad in [
            "/home/ada/x\nExecStartPre=/bin/sh -c 'touch /tmp/pwned'",
            "/home/ada/x\n* * * * * touch /tmp/pwned",
            "/home/ada/x\ry",
            "/home/ada/x\0y",
            "/home/ada/x\u{85}y",
        ] {
            for b in [Backend::SystemdUser, Backend::Cron, Backend::LaunchAgent, Backend::TaskScheduler] {
                let e = plan_install(b, cli, Path::new(bad), &env()).unwrap_err();
                assert!(e.contains("control character"), "{e}");
                assert!(plan_install(b, Path::new(bad), Path::new("/home/ada/Notes"), &env()).is_err(), "the program's path too");
                assert!(install(b, cli, Path::new(bad), &env()).is_err());
            }
        }
        assert!(plan_install(Backend::TaskScheduler, cli, Path::new(r#"C:\a"b"#), &env()).is_err());
        #[cfg(unix)]
        {
            let odd = Path::new("/home/ada/50% \"it's\" $HOME;rm -rf ~ <x>&\\");
            let p = plan_install(Backend::SystemdUser, cli, odd, &env()).unwrap();
            let unit = &p.files[0].1;
            assert_eq!(unit.lines().filter(|l| l.starts_with("ExecStart")).count(), 1, "{unit}");
            assert!(unit.contains(r#"remind "/home/ada/50%% \"it's\" $$HOME;rm -rf ~ <x>&\\""#), "{unit}");
            assert!(unit.contains("Description=Quire reminders for 50%% \"it's\" $HOME;rm -rf ~ <x>&\\\\\n"), "{unit}");
            let line = plan_install(Backend::Cron, cli, odd, &env()).unwrap().cron_line.unwrap();
            assert!(!line.contains('\n'));
            assert!(line.contains(r#"remind '/home/ada/50\% "it'\''s" $HOME;rm -rf ~ <x>&\'"#), "the cron line quotes the odd path");
            let plist = &plan_install(Backend::LaunchAgent, cli, odd, &env()).unwrap().files[0].1;
            assert!(plist.contains("<string>/home/ada/50% &quot;it's&quot; $HOME;rm -rf ~ &lt;x&gt;&amp;\\</string>"), "{plist}");
        }
        let w = plan_install(Backend::TaskScheduler, Path::new(r"C:\Q\quire-cli.exe"), Path::new(r"C:\Users\ada\50% notes & more"), &env())
            .unwrap();
        assert_eq!(w.commands[0][10], r#""C:\Q\quire-cli.exe" remind "C:\Users\ada\50% notes & more""#);
    }

    #[test]
    fn crontab_lines_are_added_once_and_removed() {
        let mine = "* * * * * quire-cli remind /v # quire-remind abcd1234";
        let t = edit_crontab("MAILTO=\"\"\n0 3 * * * backup\n", Some(mine), "# quire-remind abcd1234");
        assert_eq!(t, format!("MAILTO=\"\"\n0 3 * * * backup\n{mine}\n"));
        assert_eq!(edit_crontab(&t, Some(mine), "# quire-remind abcd1234"), t, "not twice");
        assert_eq!(edit_crontab(&t, None, "# quire-remind abcd1234"), "MAILTO=\"\"\n0 3 * * * backup\n");
        assert_eq!(edit_crontab("", None, "# x"), "");
    }

    #[test]
    fn the_app_and_the_command_never_both_show_a_reminder() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().to_path_buf();
        let vault = Path::new("/v");
        let v = quire_vault::Vault::in_memory(&[("A.md", "- [ ] Call Bo ⏰ 2026-11-05 09:00\n- [ ] Pay rent ⏰ 2026-11-05 09:00\n")]);
        let all = vault_reminders(&v);
        for round in 0..5 {
            let now = dates::plus_seconds_dt(at("2026-11-05 09:00"), 60 * round);
            crate::dropped::leftover(std::fs::remove_file(config.join("reminders").join(format!("{}.json", vault_key(vault)))));
            let mut seed = FiredLog::load_in(&config, vault);
            seed.fresh = false;
            seed.save(now).unwrap();
            let shown = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let threads: Vec<_> = (0..8)
                .map(|i| {
                    let (config, all, shown) = (config.clone(), all.clone(), std::sync::Arc::clone(&shown));
                    std::thread::spawn(move || {
                        let _lock = lock_in(&config, vault).expect("a lock");
                        let mut log = FiredLog::load_in(&config, vault);
                        let n = if i % 2 == 0 {
                            let due = take_due(&all, &mut log, now);
                            log.save(now).unwrap();
                            due.len()
                        } else {
                            claim(&mut log, all.clone(), now).len()
                        };
                        shown.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
                    })
                })
                .collect();
            for t in threads {
                t.join().unwrap();
            }
            assert_eq!(shown.load(std::sync::atomic::Ordering::SeqCst), 2, "round {round}: each reminder once");
        }
    }

    fn stored_log(config: &Path, text: &str) -> PathBuf {
        let path = config.join(FIRED_LOGS_FOLDER).join(format!("{}.json", vault_key(Path::new("/v"))));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        quire_base::fs::write_atomic(&path, text.as_bytes(), quire_base::fs::Options::STATE).unwrap();
        path
    }

    #[test]
    fn a_damaged_log_is_kept_beside_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let damaged = r#"{"format": 1, "fired": {"A.md"#;
        let path = stored_log(dir.path(), damaged);
        let mut log = FiredLog::load_in(dir.path(), Path::new("/v"));
        assert!(!log.fresh, "reminders due now are shown, not taken for old ones");
        log.save(at("2026-11-05 09:00")).unwrap();
        assert_eq!(std::fs::read_to_string(log.damaged_copy.unwrap()).unwrap(), damaged);
        assert!(std::fs::read_to_string(path).unwrap().contains("\"vault\": \"/v\""));
    }

    #[test]
    fn a_log_of_a_newer_quire_is_read_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        for newer in [r#"{"format": 2, "fired": {"k": "2026-11-05 09:00"}}"#, r#"{"format": 2, "fired": ["k"]}"#] {
            let path = stored_log(dir.path(), newer);
            let mut log = FiredLog::load_in(dir.path(), Path::new("/v"));
            assert!(!log.fresh);
            assert!(log.save(at("2026-11-05 09:00")).unwrap_err().to_string().contains("newer Quire"));
            assert_eq!(std::fs::read_to_string(path).unwrap(), newer);
        }
    }

    #[test]
    fn a_log_keeps_the_fields_it_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        let path = stored_log(dir.path(), r#"{"format": 1, "fired": {}, "later": [1, 2]}"#);
        FiredLog::load_in(dir.path(), Path::new("/v")).save(at("2026-11-05 09:00")).unwrap();
        let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(after["later"], serde_json::json!([1, 2]));
    }

    #[test]
    fn each_reminder_fires_once() {
        let dir = tempfile::tempdir().unwrap();
        let v = quire_vault::Vault::in_memory(&[
            ("A.md", "- [ ] Call Bo ⏰ 2026-11-05 09:00\n- [ ] Later ⏰ 2026-11-05 18:00\n- [x] Done ⏰ 2026-11-05 08:00\n"),
            ("B.md", "- [ ] Old ⏰ 2026-10-01 09:00\n- [ ] Field [remind:: 2026-11-05 09:30]\n"),
            ("C.md", "no reminders"),
        ]);
        let all = vault_reminders(&v);
        assert_eq!(all.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["Old", "Call Bo", "Field", "Later"]);
        let mut log = FiredLog::load_in(dir.path(), Path::new("/v"));
        assert!(log.fresh);
        assert!(take_due(&all, &mut log, at("2026-11-05 08:59")).is_empty(), "the first run only takes note");
        log.save(at("2026-11-05 08:59")).unwrap();
        let mut log = FiredLog::load_in(dir.path(), Path::new("/v"));
        assert!(!log.fresh);
        let due = take_due(&all, &mut log, at("2026-11-05 09:31"));
        assert_eq!(due.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["Call Bo", "Field"]);
        log.save(at("2026-11-05 09:31")).unwrap();
        let mut again = FiredLog::load_in(dir.path(), Path::new("/v"));
        assert_eq!(take_due(&all, &mut again, at("2026-11-05 09:32")), [], "the next run sees they were shown");
        assert_eq!(take_due(&all, &mut again, at("2026-11-05 18:00")).len(), 1);
        again.save(at("2026-12-20 00:00")).unwrap();
        assert!(again.fired.is_empty(), "old entries are forgotten");
    }
}
