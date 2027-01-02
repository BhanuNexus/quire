// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use quire_intel::chat::CancelFlag;
use serde_json::{Value, json};

use crate::catalog::CatalogEntry;
use crate::protocol::{HelloParams, HelloResult, LoadParams, LoadedModel, PROTOCOL_VERSION, Reply, Request, StatusResult, code, method};

pub const ENGINE_BIN: &str = if cfg!(windows) { "quire-ai-engine.exe" } else { "quire-ai-engine" };

pub const MAX_RESTARTS: u32 = 2;

const START_WITHIN: Duration = Duration::from_secs(20);
const LOAD_WITHIN: Duration = Duration::from_mins(10);
const STOP_WITHIN: Duration = Duration::from_millis(500);
const END_A_CANCELLED_REQUEST_WITHIN: Duration = Duration::from_secs(5);
const HELLO_ID: u64 = 0;
const STDERR_LINES_KEPT: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    NotInstalled,
    Failed(String),
    Refused { code: i32, message: String },
    Cancelled,
    GaveUp(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("the on-device AI engine isn't installed"),
            Self::Failed(why) => write!(f, "the on-device AI engine didn't work: {why}"),
            Self::Refused { message, .. } => write!(f, "the on-device AI engine said: {message}"),
            Self::Cancelled => f.write_str("stopped"),
            Self::GaveUp(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for EngineError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineSource {
    Override,
    Bundled,
    Downloaded,
}

impl EngineSource {
    pub fn required_sha256(self, bundled: Option<&str>, binary: Option<&str>) -> Option<String> {
        let pin = match self {
            Self::Override => None,
            Self::Bundled => bundled,
            Self::Downloaded => binary,
        };
        pin.filter(|s| !s.is_empty()).map(str::to_ascii_lowercase)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineConfig {
    pub path: Option<PathBuf>,
    pub source: Option<EngineSource>,
    pub sha256: Option<String>,
    pub threads: u32,
    pub quiet_limit: Option<Duration>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EngineSnapshot {
    pub installed: bool,
    pub running: bool,
    pub loaded: Vec<LoadedModel>,
    pub rss_bytes: u64,
    pub crashes: u32,
    pub gave_up: Option<String>,
    pub last_error: Option<String>,
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    pending: Arc<Mutex<HashMap<u64, Sender<Reply>>>>,
    alive: Arc<AtomicBool>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    loaded_sha256_by_model: HashMap<String, String>,
    hello: Option<HelloResult>,
}

struct Shared {
    cfg: Mutex<EngineConfig>,
    proc: Mutex<Option<Proc>>,
    next_id: AtomicU64,
    crashes: Mutex<u32>,
    gave_up: Mutex<Option<String>>,
    snapshot: Mutex<EngineSnapshot>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone)]
pub struct Engine {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").field("path", &self.path()).finish_non_exhaustive()
    }
}

impl Engine {
    pub fn new(cfg: EngineConfig) -> Self {
        Self {
            shared: Arc::new(Shared {
                cfg: Mutex::new(cfg),
                proc: Mutex::new(None),
                next_id: AtomicU64::new(1),
                crashes: Mutex::new(0),
                gave_up: Mutex::new(None),
                snapshot: Mutex::new(EngineSnapshot::default()),
            }),
        }
    }

    pub fn find(models_dir: Option<&Path>) -> Option<PathBuf> {
        Self::find_with_source(models_dir).map(|(p, _)| p)
    }

    pub fn find_with_source(models_dir: Option<&Path>) -> Option<(PathBuf, EngineSource)> {
        let from_env = std::env::var_os("QUIRE_AI_ENGINE").map(PathBuf::from);
        let exe = std::env::current_exe().ok();
        let pins = EnginePins { bundled: crate::catalog::bundled_engine_sha256(), download: &crate::catalog::this_versions_engine() };
        find_in(from_env, exe.as_deref().and_then(Path::parent), models_dir, &pins)
    }

    pub fn locate(models_dir: Option<&Path>) -> Self {
        let found = Self::find_with_source(models_dir);
        Self::new(EngineConfig { source: found.as_ref().map(|f| f.1), path: found.map(|f| f.0), ..EngineConfig::default() })
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self::new(EngineConfig { path: Some(path.into()), ..EngineConfig::default() })
    }

    pub fn path(&self) -> Option<PathBuf> {
        lock(&self.shared.cfg).path.clone()
    }

    pub fn config(&self) -> EngineConfig {
        lock(&self.shared.cfg).clone()
    }

    pub fn is_installed(&self) -> bool {
        lock(&self.shared.cfg).path.as_ref().is_some_and(|p| p.is_file())
    }

    pub fn configure(&self, cfg: EngineConfig) {
        let changed = {
            let old = lock(&self.shared.cfg);
            old.path != cfg.path || old.threads != cfg.threads || old.env != cfg.env
        };
        *lock(&self.shared.cfg) = cfg;
        if changed {
            self.stop();
            self.restart_allowed();
        }
    }

    pub fn restart_allowed(&self) {
        *lock(&self.shared.crashes) = 0;
        *lock(&self.shared.gave_up) = None;
        lock(&self.shared.snapshot).gave_up = None;
    }

    pub fn is_running(&self) -> bool {
        lock(&self.shared.proc).as_ref().is_some_and(|p| p.alive.load(Ordering::Acquire))
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let mut s = lock(&self.shared.snapshot).clone();
        s.installed = self.is_installed();
        s.running = self.is_running();
        s.crashes = *lock(&self.shared.crashes);
        s.gave_up.clone_from(&lock(&self.shared.gave_up));
        if !s.running {
            s.loaded.clear();
            s.rss_bytes = 0;
        }
        if let Some(p) = lock(&self.shared.proc).as_ref() {
            let tail: Vec<String> = lock(&p.stderr).iter().cloned().collect();
            if !tail.is_empty() {
                s.last_error = Some(tail.join("\n"));
            }
        }
        s
    }

    pub fn protocol(&self) -> Option<u32> {
        lock(&self.shared.proc).as_ref().and_then(|p| p.hello.as_ref()).map(|h| h.protocol)
    }

    pub fn refresh_status(&self) {
        if !self.is_running() {
            return;
        }
        if let Ok(v) = self.call(method::STATUS, json!({}), None, &mut |_| {}, Duration::from_secs(5))
            && let Ok(st) = serde_json::from_value::<StatusResult>(v)
        {
            let mut s = lock(&self.shared.snapshot);
            s.loaded = st.loaded;
            s.rss_bytes = st.rss_bytes;
        }
    }

    pub fn hello(&self, timeout: Duration) -> Result<HelloResult, EngineError> {
        let mut guard = lock(&self.shared.proc);
        self.ensure_running(&mut guard, timeout)
    }

    pub fn stop(&self) {
        let p = lock(&self.shared.proc).take();
        if let Some(mut p) = p {
            let req = Request { id: 0, method: method::SHUTDOWN.into(), params: json!({}) };
            let _ = writeln!(p.stdin, "{}", serde_json::to_string(&req).unwrap_or_default());
            let _ = p.stdin.flush();
            let deadline = Instant::now() + STOP_WITHIN;
            while Instant::now() < deadline {
                if matches!(p.child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = p.child.kill();
            let _ = p.child.wait();
        }
        let mut s = lock(&self.shared.snapshot);
        s.loaded.clear();
        s.rss_bytes = 0;
    }

    pub fn with_model<T>(&self, spec: &LoadParams, mut f: impl FnMut(&Self) -> Result<T, EngineError>) -> Result<T, EngineError> {
        for attempt in 0..2 {
            self.ensure_loaded(spec)?;
            match f(self) {
                Err(EngineError::Refused { code: code::MODEL_NOT_LOADED, .. }) if attempt == 0 => {
                    if let Some(p) = lock(&self.shared.proc).as_mut() {
                        p.loaded_sha256_by_model.remove(&spec.model);
                    }
                }
                other => return other,
            }
        }
        Err(EngineError::Failed("the model kept unloading".into()))
    }

    fn ensure_loaded(&self, spec: &LoadParams) -> Result<(), EngineError> {
        {
            let mut guard = lock(&self.shared.proc);
            self.ensure_running(&mut guard, START_WITHIN)?;
            if guard.as_ref().is_some_and(|p| p.loaded_sha256_by_model.get(&spec.model) == Some(&spec.sha256)) {
                return Ok(());
            }
        }
        let params = serde_json::to_value(spec).unwrap_or_default();
        let r = self.call(method::LOAD, params, None, &mut |_| {}, LOAD_WITHIN)?;
        let mem = r["mem_bytes"].as_u64().unwrap_or(0);
        if let Some(p) = lock(&self.shared.proc).as_mut() {
            p.loaded_sha256_by_model.insert(spec.model.clone(), spec.sha256.clone());
        }
        let mut s = lock(&self.shared.snapshot);
        s.loaded.retain(|m| m.model != spec.model);
        s.loaded.push(LoadedModel { model: spec.model.clone(), kind: spec.kind, mem_bytes: mem });
        Ok(())
    }

    pub fn unload(&self, model: &str) {
        if !self.is_running() {
            return;
        }
        let _ = self.call(method::UNLOAD, json!({ "model": model }), None, &mut |_| {}, Duration::from_secs(10));
        if let Some(p) = lock(&self.shared.proc).as_mut() {
            p.loaded_sha256_by_model.remove(model);
        }
        lock(&self.shared.snapshot).loaded.retain(|m| m.model != model);
    }

    pub fn call(
        &self,
        method_name: &str,
        params: Value,
        cancel: Option<&CancelFlag>,
        on_event: &mut dyn FnMut(&Value),
        quiet: Duration,
    ) -> Result<Value, EngineError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        {
            let mut guard = lock(&self.shared.proc);
            self.ensure_running(&mut guard, START_WITHIN)?;
            let p = guard.as_mut().ok_or(EngineError::NotInstalled)?;
            lock(&p.pending).insert(id, tx);
            let line = serde_json::to_string(&Request { id, method: method_name.into(), params }).unwrap_or_default();
            if writeln!(p.stdin, "{line}").and_then(|()| p.stdin.flush()).is_err() {
                lock(&p.pending).remove(&id);
                p.alive.store(false, Ordering::Release);
                return Err(EngineError::Failed("the engine stopped".into()));
            }
        }
        let quiet = lock(&self.shared.cfg).quiet_limit.unwrap_or(quiet);
        self.wait(id, rx, cancel, on_event, quiet)
    }

    fn wait(
        &self,
        id: u64,
        rx: Receiver<Reply>,
        cancel: Option<&CancelFlag>,
        on_event: &mut dyn FnMut(&Value),
        quiet: Duration,
    ) -> Result<Value, EngineError> {
        let mut last = Instant::now();
        loop {
            if cancel.is_some_and(CancelFlag::is_cancelled) {
                self.send_cancel(id);
                self.restart_unless_the_request_ends(rx);
                return Err(EngineError::Cancelled);
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(reply) => {
                    last = Instant::now();
                    if let Some(ev) = reply.event {
                        on_event(&ev);
                        continue;
                    }
                    if let Some(e) = reply.error {
                        return Err(if e.code == code::CANCELLED {
                            EngineError::Cancelled
                        } else {
                            EngineError::Refused { code: e.code, message: e.message }
                        });
                    }
                    return Ok(reply.result.unwrap_or(Value::Null));
                }
                Err(RecvTimeoutError::Timeout) => {
                    if last.elapsed() > quiet {
                        self.forget(id);
                        kill_proc(&self.shared);
                        self.count_crash("it stopped answering");
                        return Err(EngineError::Failed("it stopped answering and was restarted".into()));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(EngineError::Failed(self.crash_reason()));
                }
            }
        }
    }

    fn restart_unless_the_request_ends(&self, rx: Receiver<Reply>) {
        let shared = Arc::clone(&self.shared);
        std::thread::Builder::new()
            .name("quire-ai-cancel".into())
            .spawn(move || {
                let deadline = Instant::now() + END_A_CANCELLED_REQUEST_WITHIN;
                loop {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(r) if r.event.is_none() => return,
                        Ok(_) | Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                        _ => break,
                    }
                }
                kill_proc(&shared);
            })
            .expect("the system starts a thread");
    }

    fn send_cancel(&self, id: u64) {
        let cid = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        if let Some(p) = lock(&self.shared.proc).as_mut() {
            let line =
                serde_json::to_string(&Request { id: cid, method: method::CANCEL.into(), params: json!({ "id": id }) }).unwrap_or_default();
            let _ = writeln!(p.stdin, "{line}").and_then(|()| p.stdin.flush());
        }
    }

    fn forget(&self, id: u64) {
        if let Some(p) = lock(&self.shared.proc).as_ref() {
            lock(&p.pending).remove(&id);
        }
    }

    fn crash_reason(&self) -> String {
        let tail = lock(&self.shared.proc).as_ref().map_or_default(|p| lock(&p.stderr).iter().cloned().collect::<Vec<_>>().join(" "));
        if tail.is_empty() { "it stopped unexpectedly".into() } else { format!("it stopped unexpectedly ({tail})") }
    }

    fn count_crash(&self, why: &str) {
        let mut c = lock(&self.shared.crashes);
        *c += 1;
        if *c > MAX_RESTARTS {
            let msg = format!(
                "The on-device AI engine stopped working {} times ({why}). It was turned off until you restart it in Settings → AI.",
                *c
            );
            *lock(&self.shared.gave_up) = Some(msg);
        }
    }

    fn ensure_running(&self, guard: &mut MutexGuard<'_, Option<Proc>>, timeout: Duration) -> Result<HelloResult, EngineError> {
        if let Some(p) = guard.as_mut() {
            if p.alive.load(Ordering::Acquire)
                && let Some(h) = &p.hello
            {
                return Ok(h.clone());
            }
            let idle_exit = matches!(p.child.try_wait(), Ok(Some(s)) if s.success()) || matches!(p.child.wait(), Ok(s) if s.success());
            let tail = lock(&p.stderr).iter().cloned().collect::<Vec<_>>().join(" ");
            **guard = None;
            if !idle_exit {
                self.count_crash(if tail.is_empty() { "it stopped unexpectedly" } else { &tail });
            }
        }
        let gave_up = lock(&self.shared.gave_up).clone();
        if let Some(why) = gave_up {
            return Err(EngineError::GaveUp(why));
        }
        let cfg = lock(&self.shared.cfg).clone();
        let path = cfg.path.clone().filter(|p| p.is_file()).ok_or(EngineError::NotInstalled)?;
        Self::verify(&path, cfg.sha256.as_deref(), cfg.source)?;
        let mut p = spawn(&path, cfg.threads, &cfg.env)?;
        let hello = Request {
            id: HELLO_ID,
            method: method::HELLO.into(),
            params: serde_json::to_value(HelloParams { app_version: env!("CARGO_PKG_VERSION").into(), protocol: PROTOCOL_VERSION })
                .unwrap_or_default(),
        };
        let (tx, rx) = channel();
        lock(&p.pending).insert(HELLO_ID, tx);
        writeln!(p.stdin, "{}", serde_json::to_string(&hello).unwrap_or_default())
            .and_then(|()| p.stdin.flush())
            .map_err(|e| EngineError::Failed(e.to_string()))?;
        let reply = rx.recv_timeout(timeout);
        lock(&p.pending).remove(&HELLO_ID);
        let Ok(reply) = reply else {
            let tail = lock(&p.stderr).iter().cloned().collect::<Vec<_>>().join(" ");
            let _ = p.child.kill();
            let _ = p.child.wait();
            self.count_crash("it didn't start");
            return Err(EngineError::Failed(if tail.is_empty() { "no answer in time".into() } else { tail }));
        };
        if let Some(e) = reply.error {
            let _ = p.child.kill();
            let _ = p.child.wait();
            if e.code == code::VERSION_MISMATCH {
                return Err(EngineError::GaveUp(format!(
                    "The on-device AI engine doesn't match this version of Quire ({}). Download it again in Settings → AI.",
                    e.message
                )));
            }
            return Err(EngineError::Refused { code: e.code, message: e.message });
        }
        let h: HelloResult =
            serde_json::from_value(reply.result.unwrap_or_default()).map_err(|e| EngineError::Failed(format!("bad hello: {e}")))?;
        p.hello = Some(h.clone());
        **guard = Some(p);
        Ok(h)
    }

    fn verify(path: &Path, sha: Option<&str>, source: Option<EngineSource>) -> Result<(), EngineError> {
        let Some(sha) = sha.filter(|s| !s.is_empty()) else { return Ok(()) };
        let got = crate::download::sha256_file(path).map_err(|e| EngineError::Failed(e.to_string()))?;
        if !got.eq_ignore_ascii_case(sha) {
            return Err(EngineError::GaveUp(if source == Some(EngineSource::Bundled) {
                format!(
                    "The on-device AI engine next to Quire ({}) isn't the one this version of Quire came with, so Quire won't run it. Reinstall Quire.",
                    path.display()
                )
            } else {
                "The on-device AI engine file changed after it was verified, so Quire won't run it. Download it again in Settings → AI."
                    .into()
            }));
        }
        Ok(())
    }
}

struct EnginePins<'a> {
    bundled: Option<&'a str>,
    download: &'a CatalogEntry,
}

impl EnginePins<'_> {
    fn allow_an_engine_beside_the_app(&self) -> bool {
        self.bundled.is_some() || !self.download.is_pinned()
    }
}

fn find_in(
    from_env: Option<PathBuf>,
    exe_dir: Option<&Path>,
    models_dir: Option<&Path>,
    pins: &EnginePins<'_>,
) -> Option<(PathBuf, EngineSource)> {
    let exe_dir = exe_dir.filter(|_| pins.allow_an_engine_beside_the_app());
    [
        from_env.map(|p| (p, EngineSource::Override)),
        exe_dir.map(|d| (d.join(ENGINE_BIN), EngineSource::Bundled)),
        models_dir.map(|d| (d.join(crate::catalog::ENGINE_ID).join(ENGINE_BIN), EngineSource::Downloaded)),
    ]
    .into_iter()
    .flatten()
    .find(|(p, _)| p.is_file())
}

impl Drop for Shared {
    fn drop(&mut self) {
        let proc = lock(&self.proc).take();
        if let Some(mut p) = proc {
            let _ = writeln!(p.stdin, r#"{{"id":0,"method":"shutdown","params":{{}}}}"#);
            let _ = p.child.kill();
            let _ = p.child.wait();
        }
    }
}

fn kill_proc(shared: &Shared) {
    let proc = lock(&shared.proc).take();
    if let Some(mut p) = proc {
        let _ = p.child.kill();
        let _ = p.child.wait();
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "starts the on-device AI engine, a Quire binary the person installed (P6: only when AI is turned on)"
)]
fn command_at_low_priority(path: &Path) -> Command {
    #[cfg(unix)]
    {
        if let Some(nice) = ["/usr/bin/nice", "/bin/nice"].iter().map(Path::new).find(|p| p.is_file()) {
            let mut c = Command::new(nice);
            c.arg("-n").arg(NICENESS).arg(path);
            return c;
        }
        Command::new(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = Command::new(path);
        c.creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
        c
    }
    #[cfg(not(any(unix, windows)))]
    {
        Command::new(path)
    }
}

#[cfg(unix)]
const NICENESS: &str = "10";

type SpawnRequest = (Command, Sender<std::io::Result<Child>>);

fn spawner() -> &'static std::sync::OnceLock<Mutex<Sender<SpawnRequest>>> {
    static SPAWNER: std::sync::OnceLock<Mutex<Sender<SpawnRequest>>> = std::sync::OnceLock::new();
    &SPAWNER
}

pub fn prepare_spawner() {
    spawner().get_or_init(|| {
        let (tx, rx) = channel::<SpawnRequest>();
        let _ = std::thread::Builder::new().name("quire-ai-spawn".into()).spawn(move || {
            for (mut cmd, reply) in rx {
                let _ = reply.send(cmd.spawn());
            }
        });
        Mutex::new(tx)
    });
}

pub fn spawn_command(mut cmd: Command) -> std::io::Result<Child> {
    if let Some(tx) = spawner().get() {
        let (reply_tx, reply_rx) = channel();
        let sent = lock(tx).send((cmd, reply_tx));
        match sent {
            Ok(()) => return reply_rx.recv().unwrap_or_else(|_| Err(std::io::Error::other("the engine's spawner thread stopped"))),
            Err(std::sync::mpsc::SendError((back, _))) => cmd = back,
        }
    }
    cmd.spawn()
}

fn hang_up_on_everyone_still_waiting(pending: &Mutex<HashMap<u64, Sender<Reply>>>) {
    lock(pending).clear();
}

fn spawn(path: &Path, threads: u32, env: &[(String, String)]) -> Result<Proc, EngineError> {
    let mut cmd = command_at_low_priority(path);
    cmd.envs(env.iter().map(|(k, v)| (k, v)));
    if threads > 0 {
        const CANDLE_THREAD_VARS: [&str; 2] = ["RAYON_NUM_THREADS", "CANDLE_NUM_THREADS"];
        cmd.envs(CANDLE_THREAD_VARS.map(|name| (name, threads.to_string())));
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn_command(cmd).map_err(|e| EngineError::Failed(e.to_string()))?;
    let stdin = child.stdin.take().ok_or_else(|| EngineError::Failed("no stdin".into()))?;
    let stdout = child.stdout.take().ok_or_else(|| EngineError::Failed("no stdout".into()))?;
    let stderr = child.stderr.take();
    let pending: Arc<Mutex<HashMap<u64, Sender<Reply>>>> = Arc::default();
    let alive = Arc::new(AtomicBool::new(true));
    let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
    {
        let pending = Arc::clone(&pending);
        let alive = Arc::clone(&alive);
        std::thread::Builder::new()
            .name("quire-ai-engine-out".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let Ok(reply) = serde_json::from_str::<Reply>(&line) else { continue };
                    let (rid, last) = (reply.id, reply.event.is_none());
                    let tx = lock(&pending).get(&rid).cloned();
                    if let Some(tx) = tx {
                        let _ = tx.send(reply);
                        if last {
                            lock(&pending).remove(&rid);
                        }
                    }
                }
                alive.store(false, Ordering::Release);
                hang_up_on_everyone_still_waiting(&pending);
            })
            .map_err(|e| EngineError::Failed(e.to_string()))?;
    }
    if let Some(err) = stderr {
        let tail = Arc::clone(&tail);
        let _ = std::thread::Builder::new().name("quire-ai-engine-err".into()).spawn(move || {
            for line in BufReader::new(err).lines() {
                let Ok(line) = line else { break };
                let mut t = lock(&tail);
                t.push_back(line.chars().take(300).collect());
                while t.len() > STDERR_LINES_KEPT {
                    t.pop_front();
                }
            }
        });
    }
    Ok(Proc { child, stdin, pending, alive, stderr: tail, loaded_sha256_by_model: HashMap::new(), hello: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::engine_entry;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_engine_starts_at_its_own_priority_from_a_lowered_thread() {
        let Some(nice) = ["/usr/bin/nice", "/bin/nice"].into_iter().map(Path::new).find(|p| p.is_file()) else { return };
        let niceness = |via_spawner: bool| {
            let mut cmd = command_at_low_priority(nice);
            cmd.stdout(Stdio::piped());
            let child = if via_spawner { spawn_command(cmd) } else { cmd.spawn() }.unwrap();
            String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap().trim().to_string()
        };
        let from_a_normal_thread = niceness(false);
        prepare_spawner();
        let (lowered, ours) = std::thread::spawn(move || {
            quire_index::background::lower_priority();
            (niceness(false), niceness(true))
        })
        .join()
        .unwrap();
        assert_eq!(lowered, "19", "started in place, the engine inherits the job's priority");
        assert_eq!(ours, from_a_normal_thread);
    }

    #[test]
    fn a_missing_engine_is_reported_as_such() {
        let e = Engine::new(EngineConfig::default());
        assert_eq!(e.hello(Duration::from_millis(10)), Err(EngineError::NotInstalled));
        let missing = Engine::at("/nonexistent/quire-ai-engine");
        assert_eq!(missing.hello(Duration::from_millis(100)), Err(EngineError::NotInstalled));
        assert!(!missing.snapshot().installed);
    }

    #[test]
    fn a_swapped_binary_is_refused_even_with_its_old_modification_time() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("quire-ai-engine");
        std::fs::write(&bin, b"the engine that was downloaded").unwrap();
        let sha = crate::download::sha256_file(&bin).unwrap();
        Engine::verify(&bin, Some(&sha), Some(EngineSource::Downloaded)).unwrap();
        let mtime = std::fs::metadata(&bin).unwrap().modified().unwrap();
        std::fs::write(&bin, b"something else entirely, same size?").unwrap();
        std::fs::File::options().write(true).open(&bin).unwrap().set_modified(mtime).unwrap();
        assert!(matches!(Engine::verify(&bin, Some(&sha), Some(EngineSource::Downloaded)), Err(EngineError::GaveUp(_))));
        Engine::verify(&bin, None, None).unwrap();
    }

    #[test]
    fn the_engine_is_found_in_order_and_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let (env_dir, app, models) = (dir.path().join("env"), dir.path().join("app"), dir.path().join("models"));
        for d in [&env_dir, &app, &models.join(crate::catalog::ENGINE_ID)] {
            std::fs::create_dir_all(d).unwrap();
        }
        let from_env = env_dir.join(ENGINE_BIN);
        let unpinned = engine_entry("0.14.0", "test-target", "");
        let pins = EnginePins { bundled: None, download: &unpinned };
        let find = || find_in(Some(from_env.clone()), Some(&app), Some(&models), &pins).map(|f| f.1);
        assert_eq!(find(), None);
        std::fs::write(models.join(crate::catalog::ENGINE_ID).join(ENGINE_BIN), b"downloaded").unwrap();
        assert_eq!(find(), Some(EngineSource::Downloaded));
        std::fs::write(app.join(ENGINE_BIN), b"bundled").unwrap();
        assert_eq!(find(), Some(EngineSource::Bundled), "an engine next to the app wins over a downloaded one");
        std::fs::write(&from_env, b"mine").unwrap();
        assert_eq!(find(), Some(EngineSource::Override), "QUIRE_AI_ENGINE wins over both");
    }

    #[test]
    fn an_engine_left_beside_a_build_packaged_without_one_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let (app, models) = (dir.path().join("app"), dir.path().join("models"));
        let downloaded = models.join(crate::catalog::ENGINE_ID);
        for d in [&app, &downloaded] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(app.join(ENGINE_BIN), b"left by the last version").unwrap();
        let pinned = engine_entry("0.14.0", "test-target", &format!("{} 7000000", "a".repeat(64)));
        let unpinned = engine_entry("0.14.0", "test-target", "");
        let bundled = "b".repeat(64);
        let find = |bundled, download| find_in(None, Some(&app), Some(&models), &EnginePins { bundled, download }).map(|f| f.1);
        assert_eq!(find(None, &pinned), None);
        assert_eq!(find(Some(bundled.as_str()), &pinned), Some(EngineSource::Bundled), "packaged with one");
        assert_eq!(find(None, &unpinned), Some(EngineSource::Bundled), "a development build");
        std::fs::write(downloaded.join(ENGINE_BIN), b"downloaded").unwrap();
        assert_eq!(find(None, &pinned), Some(EngineSource::Downloaded), "the one left behind doesn't hide it");
    }

    #[test]
    fn a_bundled_engine_is_checked_against_a_pin_in_release_builds() {
        let (bundled, binary) = ("A".repeat(64), "b".repeat(64));
        let s = EngineSource::Bundled;
        assert_eq!(s.required_sha256(Some(&bundled), Some(&binary)), Some("a".repeat(64)), "the packaged file's own hash");
        assert_eq!(s.required_sha256(None, Some(&binary)), None, "never the downloaded engine's");
        assert_eq!(s.required_sha256(Some(""), Some(&binary)), None);
        assert_eq!(s.required_sha256(None, None), None, "development builds have no pin");
        assert_eq!(EngineSource::Downloaded.required_sha256(Some(&bundled), Some(&binary)), Some(binary.clone()));
        assert_eq!(EngineSource::Override.required_sha256(Some(&bundled), Some(&binary)), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_bundled_engine_that_fails_its_check_is_never_started() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ran = dir.path().join("ran");
        let bin = dir.path().join(ENGINE_BIN);
        std::fs::write(&bin, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let good = crate::download::sha256_file(&bin).unwrap();
        let cfg = |sha: &str| EngineConfig {
            path: Some(bin.clone()),
            source: Some(EngineSource::Bundled),
            sha256: EngineSource::Bundled.required_sha256(Some(sha), None),
            ..EngineConfig::default()
        };
        let e = Engine::new(cfg(&"0".repeat(64)));
        let Err(EngineError::GaveUp(why)) = e.hello(Duration::from_secs(5)) else { panic!("a wrong engine must be refused") };
        assert!(why.contains("Reinstall Quire"), "{why}");
        assert!(!ran.exists(), "the refused engine was started");
        let e = Engine::new(cfg(&good));
        assert!(matches!(e.hello(Duration::from_secs(5)), Err(EngineError::Failed(_))));
        assert!(ran.exists(), "the packaged engine wasn't started");
    }
}
