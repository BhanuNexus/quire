// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::Engine as _;
use quire_ai::protocol::{
    EmbedParams, EmbedResult, GenUsage, GenerateParams, HelloParams, HelloResult, LoadParams, LoadResult, LoadedModel,
    MIN_PROTOCOL_VERSION, ModelKind, OcrLine, OcrParams, OcrResult, PROTOCOL_VERSION, Reply, Request, StatusResult, TranscribeParams,
    TranscribeResult, code, method,
};
use serde_json::{Value, json};

pub mod template;

pub const ENGINE_COMPUTE_VERSION: u32 = 1;

#[cfg(feature = "models")]
pub mod models;

#[cfg(feature = "models")]
pub mod qwen3;

#[cfg(feature = "models")]
pub mod deltanet;

#[cfg(feature = "models")]
pub mod qwen35;

#[cfg(feature = "models")]
pub mod safetensors;

#[cfg(feature = "models")]
pub mod mel;

#[cfg(feature = "models")]
pub mod whisper;

pub mod fake;

pub type Failure = (i32, String);

pub trait Backend: Send + 'static {
    fn devices(&self) -> Vec<String>;
    fn load(&mut self, p: &LoadParams) -> Result<u64, Failure>;
    fn unload(&mut self, model: &str);
    fn embed(&mut self, p: &EmbedParams) -> Result<(u32, Vec<f32>), Failure>;
    fn generate(&mut self, p: &GenerateParams, cancel: &AtomicBool, emit: &mut dyn FnMut(Value)) -> Result<GenUsage, Failure>;
    fn ocr(&mut self, p: &OcrParams, cancel: &AtomicBool) -> Result<Vec<OcrLine>, Failure>;
    fn transcribe(&mut self, p: &TranscribeParams, cancel: &AtomicBool) -> Result<TranscribeResult, Failure>;
}

pub const DEFAULT_IDLE_UNLOAD: Duration = Duration::from_mins(5);
pub const EXIT_WHEN_EMPTY: Duration = Duration::from_mins(10);
const MAX_TEXTS_PER_REQUEST: usize = 64;

struct Loaded {
    kind: ModelKind,
    mem: u64,
    idle_after: Duration,
    last_used: Instant,
}

#[derive(Default)]
struct State {
    loaded: HashMap<String, Loaded>,
    busy: bool,
    empty_since: Option<Instant>,
}

struct Job {
    req: Request,
    cancel: Arc<AtomicBool>,
}

enum Work {
    Job(Job),
    Unload(String),
}

type Out = Arc<Mutex<std::io::Stdout>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn send(out: &Out, r: &Reply) -> bool {
    let line = serde_json::to_string(r).unwrap_or_default();
    let mut o = lock(out);
    writeln!(o, "{line}").and_then(|()| o.flush()).is_ok()
}

pub fn serve<B: Backend>(backend: B, idle_exit: Option<Duration>) {
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    let state = Arc::new(Mutex::new(State { empty_since: Some(Instant::now()), ..State::default() }));
    let (work_tx, work_rx) = channel::<Work>();
    let cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>> = Arc::default();
    {
        let (out, state, cancels) = (Arc::clone(&out), Arc::clone(&state), Arc::clone(&cancels));
        std::thread::Builder::new()
            .name("quire-ai-worker".into())
            .spawn(move || worker(backend, &work_rx, &out, &state, &cancels))
            .expect("the worker thread starts");
    }
    let (line_tx, line_rx) = channel::<Option<String>>();
    std::thread::Builder::new()
        .name("quire-engine-stdin".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if line_tx.send(Some(line)).is_err() {
                    return;
                }
            }
            let _ = line_tx.send(None);
        })
        .expect("the system starts a thread");
    let idle_exit = idle_exit.unwrap_or(EXIT_WHEN_EMPTY);
    let mut greeted = false;
    loop {
        match line_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                match control(&line, &mut greeted, &state, &cancels, &work_tx) {
                    Control::Reply(r) => {
                        if !send(&out, &r) {
                            return;
                        }
                    }
                    Control::Queued => {}
                    Control::Exit(r) => {
                        send(&out, &r);
                        return;
                    }
                }
            }
            Ok(None) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                let st = lock(&state);
                let now = Instant::now();
                #[expect(clippy::iter_over_hash_type, reason = "each idle model gets its own Unload; their order doesn't matter")]
                for (m, l) in &st.loaded {
                    if !st.busy && now.duration_since(l.last_used) > l.idle_after {
                        let _ = work_tx.send(Work::Unload(m.clone()));
                    }
                }
                if !st.busy && st.loaded.is_empty() && st.empty_since.is_some_and(|t| now.duration_since(t) > idle_exit) {
                    return;
                }
            }
        }
    }
}

enum Control {
    Reply(Reply),
    Queued,
    Exit(Reply),
}

fn control(
    line: &str,
    greeted: &mut bool,
    state: &Mutex<State>,
    cancels: &Mutex<HashMap<u64, Arc<AtomicBool>>>,
    work: &Sender<Work>,
) -> Control {
    let req: Request = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => return Control::Reply(Reply::err(0, code::BAD_PARAMS, format!("not a request: {e}"))),
    };
    match req.method.as_str() {
        method::HELLO => Control::Reply(hello(&req, greeted)),
        method::SHUTDOWN => Control::Exit(Reply::ok(req.id, json!({}))),
        _ if !*greeted => Control::Reply(Reply::err(req.id, code::BAD_PARAMS, "say hello first")),
        method::CANCEL => {
            if let Some(id) = req.params["id"].as_u64()
                && let Some(flag) = lock(cancels).get(&id)
            {
                flag.store(true, Ordering::Release);
            }
            Control::Reply(Reply::ok(req.id, json!({})))
        }
        method::STATUS => {
            let st = lock(state);
            let loaded = st.loaded.iter().map(|(m, l)| LoadedModel { model: m.clone(), kind: l.kind, mem_bytes: l.mem }).collect();
            let rss = rss_bytes_on_linux().unwrap_or_else(|| st.loaded.values().map(|l| l.mem).sum());
            Control::Reply(Reply::ok(req.id, serde_json::to_value(StatusResult { loaded, rss_bytes: rss }).unwrap_or_default()))
        }
        method::LOAD | method::UNLOAD | method::EMBED | method::GENERATE | method::OCR | method::TRANSCRIBE => {
            let cancel = Arc::new(AtomicBool::new(false));
            lock(cancels).insert(req.id, Arc::clone(&cancel));
            let _ = work.send(Work::Job(Job { req, cancel }));
            Control::Queued
        }
        other => Control::Reply(Reply::err(req.id, code::UNKNOWN_METHOD, format!("{other} isn't a method of this engine"))),
    }
}

fn hello(req: &Request, greeted: &mut bool) -> Reply {
    match serde_json::from_value::<HelloParams>(req.params.clone()) {
        Ok(h) if h.app_version != env!("CARGO_PKG_VERSION") || !(MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&h.protocol) => {
            Reply::err(
                req.id,
                code::VERSION_MISMATCH,
                format!(
                    "engine {} (protocol {PROTOCOL_VERSION}), app {} (protocol {})",
                    env!("CARGO_PKG_VERSION"),
                    h.app_version,
                    h.protocol
                ),
            )
        }
        Ok(_) => {
            *greeted = true;
            let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
            let mut devices = vec!["cpu".to_string()];
            if cfg!(all(feature = "metal", target_os = "macos")) {
                devices.push("metal".into());
            }
            let h = HelloResult {
                engine_version: env!("CARGO_PKG_VERSION").into(),
                protocol: PROTOCOL_VERSION,
                devices,
                threads: u32::try_from(threads).unwrap_or(1),
            };
            Reply::ok(req.id, serde_json::to_value(h).unwrap_or_default())
        }
        Err(e) => Reply::err(req.id, code::BAD_PARAMS, e.to_string()),
    }
}

fn worker<B: Backend>(
    mut backend: B,
    rx: &Receiver<Work>,
    out: &Out,
    state: &Mutex<State>,
    cancels: &Mutex<HashMap<u64, Arc<AtomicBool>>>,
) {
    while let Ok(w) = rx.recv() {
        let job = match w {
            Work::Unload(m) => {
                backend.unload(&m);
                let mut st = lock(state);
                st.loaded.remove(&m);
                if st.loaded.is_empty() {
                    st.empty_since = Some(Instant::now());
                }
                continue;
            }
            Work::Job(j) => j,
        };
        let id = job.req.id;
        if job.cancel.load(Ordering::Acquire) {
            send(out, &Reply::err(id, code::CANCELLED, "cancelled"));
            lock(cancels).remove(&id);
            continue;
        }
        lock(state).busy = true;
        let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut backend, &job, out, state)))
            .unwrap_or_else(|_| Reply::err(id, code::FAILED, "the model failed on this input"));
        {
            let mut st = lock(state);
            st.busy = false;
            if st.loaded.is_empty() && st.empty_since.is_none() {
                st.empty_since = Some(Instant::now());
            }
        }
        lock(cancels).remove(&id);
        if !send(out, &reply) {
            return;
        }
    }
}

fn touch(state: &Mutex<State>, model: &str) -> bool {
    let mut st = lock(state);
    st.loaded.get_mut(model).map(|l| l.last_used = Instant::now()).is_some()
}

fn not_loaded(id: u64, model: &str) -> Reply {
    Reply::err(id, code::MODEL_NOT_LOADED, format!("{model} isn't loaded"))
}

fn unload_other_language_models<B: Backend>(backend: &mut B, state: &Mutex<State>, keep: &str) {
    let others: Vec<String> = {
        let st = lock(state);
        st.loaded.iter().filter(|(m, l)| l.kind == ModelKind::Llm && *m != keep).map(|(m, _)| m.clone()).collect()
    };
    for m in others {
        backend.unload(&m);
        lock(state).loaded.remove(&m);
    }
}

fn run<B: Backend>(backend: &mut B, job: &Job, out: &Out, state: &Mutex<State>) -> Reply {
    let id = job.req.id;
    let params = job.req.params.clone();
    let bad = |e: serde_json::Error| Reply::err(id, code::BAD_PARAMS, e.to_string());
    match job.req.method.as_str() {
        method::LOAD => {
            let p: LoadParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return bad(e),
            };
            if p.kind == ModelKind::Llm {
                unload_other_language_models(backend, state, &p.model);
            }
            match backend.load(&p) {
                Ok(mem) => {
                    let idle_after = if p.idle_unload_s == 0 { DEFAULT_IDLE_UNLOAD } else { Duration::from_secs(p.idle_unload_s) };
                    let mut st = lock(state);
                    st.loaded.insert(p.model.clone(), Loaded { kind: p.kind, mem, idle_after, last_used: Instant::now() });
                    st.empty_since = None;
                    Reply::ok(id, serde_json::to_value(LoadResult { loaded: true, mem_bytes: mem }).unwrap_or_default())
                }
                Err((c, m)) => Reply::err(id, c, m),
            }
        }
        method::UNLOAD => {
            let model = params["model"].as_str().unwrap_or_default().to_string();
            backend.unload(&model);
            let mut st = lock(state);
            st.loaded.remove(&model);
            if st.loaded.is_empty() {
                st.empty_since = Some(Instant::now());
            }
            Reply::ok(id, json!({}))
        }
        method::EMBED => {
            let p: EmbedParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return bad(e),
            };
            if p.texts.len() > MAX_TEXTS_PER_REQUEST {
                return Reply::err(id, code::BAD_PARAMS, format!("at most {MAX_TEXTS_PER_REQUEST} texts per request"));
            }
            if !touch(state, &p.model) {
                return not_loaded(id, &p.model);
            }
            match backend.embed(&p) {
                Ok((dims, flat)) => {
                    let bytes: Vec<u8> = flat.iter().flat_map(|x| half::f16::from_f32(*x).to_le_bytes()).collect();
                    let r = EmbedResult { dims, vectors_f16_b64: base64::engine::general_purpose::STANDARD.encode(bytes) };
                    Reply::ok(id, serde_json::to_value(r).unwrap_or_default())
                }
                Err((c, m)) => Reply::err(id, c, m),
            }
        }
        method::GENERATE => {
            let p: GenerateParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return bad(e),
            };
            if !touch(state, &p.model) {
                return not_loaded(id, &p.model);
            }
            let r = backend.generate(&p, &job.cancel, &mut |ev| {
                send(out, &Reply::event(id, ev));
            });
            touch(state, &p.model);
            match r {
                Ok(usage) => Reply::ok(id, json!({ "done": true, "usage": usage })),
                Err((c, m)) => Reply::err(id, c, m),
            }
        }
        method::OCR => {
            let p: OcrParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return bad(e),
            };
            if !touch(state, &p.model_set) {
                return not_loaded(id, &p.model_set);
            }
            match backend.ocr(&p, &job.cancel) {
                Ok(lines) => Reply::ok(id, serde_json::to_value(OcrResult { lines }).unwrap_or_default()),
                Err((c, m)) => Reply::err(id, c, m),
            }
        }
        method::TRANSCRIBE => {
            let p: TranscribeParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => return bad(e),
            };
            if !touch(state, &p.model) {
                return not_loaded(id, &p.model);
            }
            let r = backend.transcribe(&p, &job.cancel);
            touch(state, &p.model);
            match r {
                Ok(t) => Reply::ok(id, serde_json::to_value(t).unwrap_or_default()),
                Err((c, m)) => Reply::err(id, c, m),
            }
        }
        other => Reply::err(id, code::UNKNOWN_METHOD, format!("{other} isn't a method of this engine")),
    }
}

fn rss_bytes_on_linux() -> Option<u64> {
    const PAGE_BYTES: u64 = 4096;
    let s = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = s.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * PAGE_BYTES)
}

#[expect(clippy::print_stdout, reason = "`--version` answers on stdout")]
pub fn handle_args(name: &str) -> bool {
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("{name} {}", env!("CARGO_PKG_VERSION"));
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compute_version_is_written_as_packaging_reads_it() {
        let src = include_str!("lib.rs");
        let line = format!("pub const ENGINE_COMPUTE_VERSION: u32 = {ENGINE_COMPUTE_VERSION};");
        assert_eq!(src.matches(line.as_str()).count(), 1, "{line}");
    }

    #[test]
    fn one_language_model_at_a_time() {
        let mut backend = fake::FakeBackend::default();
        let state = Mutex::new(State::default());
        let out: Out = Arc::new(Mutex::new(std::io::stdout()));
        let load = |id: u64, model: &str, kind: &str| {
            Job {
            req: serde_json::from_value(json!({"id": id, "method": "load", "params": {
                "model": model, "path": format!("/models/{model}"), "sha256": "", "kind": kind, "ctx": 0, "idle_unload_s": 0, "threads": 0, "gpu": "off"
            }}))
            .unwrap(),
            cancel: Arc::new(AtomicBool::new(false)),
        }
        };
        for (i, (model, kind)) in [("bge", "embed"), ("qwen3.5-4b", "llm"), ("ocrs", "ocr"), ("qwen3.5-9b", "llm")].into_iter().enumerate()
        {
            let r = run(&mut backend, &load(i as u64, model, kind), &out, &state);
            assert!(r.error.is_none(), "{model}: {:?}", r.error);
        }
        let mut loaded: Vec<String> = lock(&state).loaded.keys().cloned().collect();
        loaded.sort();
        assert_eq!(loaded, ["bge", "ocrs", "qwen3.5-9b"]);
        assert!(run(&mut backend, &load(9, "qwen3.5-9b", "llm"), &out, &state).error.is_none());
        assert!(lock(&state).loaded.contains_key("qwen3.5-9b"), "loading the same model again keeps it");
    }

    #[test]
    fn hello_checks_versions_and_gates_everything_else() {
        let state = Mutex::new(State::default());
        let cancels = Mutex::new(HashMap::new());
        let (tx, rx) = channel();
        let mut greeted = false;
        let call = |line: &str, greeted: &mut bool| match control(line, greeted, &state, &cancels, &tx) {
            Control::Reply(r) | Control::Exit(r) => Some(r),
            Control::Queued => None,
        };
        let r = call(r#"{"id":1,"method":"status","params":{}}"#, &mut greeted).unwrap();
        assert_eq!(r.error.unwrap().code, code::BAD_PARAMS, "hello comes first");
        let r = call(r#"{"id":2,"method":"hello","params":{"app_version":"0.0.1","protocol":1}}"#, &mut greeted).unwrap();
        assert_eq!(r.error.unwrap().code, code::VERSION_MISMATCH);
        assert!(!greeted);
        let newer = format!(r#"{{"id":2,"method":"hello","params":{{"app_version":"{}","protocol":99}}}}"#, env!("CARGO_PKG_VERSION"));
        assert_eq!(call(&newer, &mut greeted).unwrap().error.unwrap().code, code::VERSION_MISMATCH, "a protocol from the future");
        let hello = format!(r#"{{"id":3,"method":"hello","params":{{"app_version":"{}","protocol":1}}}}"#, env!("CARGO_PKG_VERSION"));
        let h: HelloResult = serde_json::from_value(call(&hello, &mut greeted).unwrap().result.unwrap()).unwrap();
        assert_eq!(h.protocol, PROTOCOL_VERSION, "protocol 1, from before `transcribe`, is accepted");
        assert!(h.devices.contains(&"cpu".to_string()));
        assert!(call(r#"{"id":4,"method":"embed","params":{}}"#, &mut greeted).is_none(), "model work is queued");
        assert!(matches!(rx.try_recv(), Ok(Work::Job(_))));
        assert!(call(r#"{"id":5,"method":"cancel","params":{"id":4}}"#, &mut greeted).unwrap().error.is_none());
        assert!(cancels.lock().unwrap()[&4].load(Ordering::Acquire), "cancel reaches the queued request");
        assert_eq!(call(r#"{"id":6,"method":"nope","params":{}}"#, &mut greeted).unwrap().error.unwrap().code, code::UNKNOWN_METHOD);
        assert!(call("garbage", &mut greeted).unwrap().error.is_some());
    }
}
