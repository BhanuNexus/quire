// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use quire_index::semantic::Embedder;
use quire_intel::chat::{CancelFlag, ChatEvent, ChatModel, ChatRequest, Locality, StopReason, Usage};
use quire_intel::llm::LlmError;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::catalog::{CatalogEntry, Tier};
use crate::engine::{Engine, EngineError};
use crate::protocol::{
    EmbedResult, GenUsage, LoadParams, ModelKind, OcrLine, OcrResult, PdfPage, StopKind, TRANSCRIBE_SINCE, TranscribeResult, code, method,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSetup {
    pub models_dir: PathBuf,
    pub threads: u32,
    pub gpu: String,
    pub idle_unload_s: u64,
    pub fast_prompts: bool,
    pub verify_files: bool,
}

#[derive(Debug, Clone)]
struct FileCheck {
    models: PathBuf,
    entry: CatalogEntry,
}

impl FileCheck {
    fn new(entry: &CatalogEntry, setup: &LocalSetup) -> Option<Self> {
        setup.verify_files.then(|| Self { models: setup.models_dir.clone(), entry: entry.clone() })
    }
}

fn check_files_unless_loaded(check: Option<&FileCheck>, engine: &Engine, spec: &LoadParams) -> Result<(), EngineError> {
    let Some(c) = check else { return Ok(()) };
    if engine.snapshot().loaded.iter().any(|m| m.model == spec.model) {
        return Ok(());
    }
    crate::download::verify_for_load(&c.models, &c.entry).map_err(EngineError::GaveUp)
}

pub fn load_params(entry: &CatalogEntry, kind: ModelKind, setup: &LocalSetup) -> LoadParams {
    LoadParams {
        model: entry.id.clone(),
        path: setup.models_dir.join(&entry.id).to_string_lossy().into_owned(),
        sha256: entry.files.first().map_or_default(|f| f.sha256.clone()),
        kind,
        ctx: CONTEXT_TOKENS,
        idle_unload_s: setup.idle_unload_s,
        threads: setup.threads,
        gpu: setup.gpu.clone(),
        options: json!({
            "pooling": entry.pooling,
            "files": entry.files.iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
            "repack": if setup.fast_prompts { "all" } else { "auto" },
        }),
    }
}

#[derive(Debug, Default)]
struct F16Cache {
    path: Option<PathBuf>,
    model: String,
    dims: usize,
    map: HashMap<u64, Vec<half::f16>>,
    used: HashSet<u64>,
    unsaved: usize,
}

const MAGIC: &[u8; 4] = b"QVF1";
const KEY_LEN: usize = 8;
const TEXTS_PER_REQUEST: usize = 64;
const SAVE_AFTER_NEW_VECTORS: usize = 2000;
const CONTEXT_TOKENS: u32 = 8192;
const PDF_DPI: u32 = 200;
const OCR_CACHE_FORMAT: u64 = 1;

impl F16Cache {
    fn open(path: Option<PathBuf>, model: &str) -> Self {
        let mut c = Self { path, model: model.to_string(), ..Self::default() };
        let Some(p) = &c.path else { return c };
        let Ok(bytes) = std::fs::read(p) else { return c };
        let Some(rest) = bytes.strip_prefix(MAGIC.as_slice()) else { return c };
        let u32_at = |b: &[u8], i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize);
        let (Some(dims), Some(mlen)) = (u32_at(rest, 0), u32_at(rest, 4)) else { return c };
        if rest.get(8..8 + mlen) != Some(model.as_bytes()) || dims == 0 {
            return c;
        }
        c.dims = dims;
        let mut i = 8 + mlen;
        let rec = KEY_LEN + dims * 2;
        while i + rec <= rest.len() {
            let key = u64::from_le_bytes(rest[i..i + KEY_LEN].try_into().unwrap_or([0; 8]));
            let v = rest[i + KEY_LEN..i + rec].as_chunks::<2>().0.iter().map(|b| half::f16::from_le_bytes([b[0], b[1]])).collect();
            c.map.insert(key, v);
            i += rec;
        }
        c
    }

    fn key(prefix: &str, text: &str) -> u64 {
        let mut h = Sha256::new();
        h.update(prefix.as_bytes());
        h.update([0]);
        h.update(text.as_bytes());
        let d = h.finalize();
        u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
    }

    fn get(&mut self, key: u64) -> Option<Vec<f32>> {
        let v = self.map.get(&key)?;
        self.used.insert(key);
        Some(v.iter().map(|x| x.to_f32()).collect())
    }

    fn put(&mut self, key: u64, v: &[f32]) {
        if self.dims == 0 {
            self.dims = v.len();
        }
        if v.len() != self.dims {
            return;
        }
        self.map.insert(key, v.iter().map(|x| half::f16::from_f32(*x)).collect());
        self.used.insert(key);
        self.unsaved += 1;
    }

    fn save(&mut self) {
        let Some(p) = self.path.clone() else { return };
        if self.unsaved == 0 || self.dims == 0 {
            return;
        }
        let most_were_used = self.used.len() * 2 >= self.map.len();
        if most_were_used {
            let used = std::mem::take(&mut self.used);
            self.map.retain(|k, _| used.contains(k));
            self.used = used;
        }
        let mut out = Vec::with_capacity(16 + self.model.len() + self.map.len() * (KEY_LEN + self.dims * 2));
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&u32::try_from(self.dims).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&u32::try_from(self.model.len()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(self.model.as_bytes());
        let mut keys: Vec<_> = self.map.keys().copied().collect();
        keys.sort_unstable();
        for k in keys {
            out.extend_from_slice(&k.to_le_bytes());
            for x in &self.map[&k] {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        if quire_base::fs::write_atomic(&p, &out, quire_base::fs::Options::STATE).is_ok() {
            self.unsaved = 0;
        }
    }
}

pub struct LocalEmbedder {
    engine: Engine,
    spec: LoadParams,
    label: String,
    query_prefix: String,
    passage_prefix: String,
    cache: Mutex<F16Cache>,
    files: Option<FileCheck>,
}

impl LocalEmbedder {
    pub fn new(engine: Engine, entry: &CatalogEntry, setup: &LocalSetup, cache_dir: Option<&Path>) -> Self {
        let path = cache_dir.map(|d| d.join(format!("vectors-{}.f16", entry.id)));
        Self {
            engine,
            spec: load_params(entry, ModelKind::Embed, setup),
            files: FileCheck::new(entry, setup),
            label: format!("{} (on this computer)", entry.display_name()),
            query_prefix: entry.query_prefix.clone(),
            passage_prefix: entry.passage_prefix.clone(),
            cache: Mutex::new(F16Cache::open(path, &entry.id)),
        }
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, F16Cache> {
        self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn embed_with(&self, texts: &[&str], prefix: &str) -> Result<Vec<Vec<f32>>, EngineError> {
        let keys: Vec<u64> = texts.iter().map(|t| F16Cache::key(prefix, t)).collect();
        let mut out: Vec<Option<Vec<f32>>> = {
            let mut c = self.cache();
            keys.iter().map(|k| c.get(*k)).collect()
        };
        let missing: Vec<usize> = (0..texts.len()).filter(|&i| out[i].is_none()).collect();
        for batch in missing.chunks(TEXTS_PER_REQUEST) {
            let batch_texts: Vec<&str> = batch.iter().map(|&i| texts[i]).collect();
            check_files_unless_loaded(self.files.as_ref(), &self.engine, &self.spec)?;
            let vecs = self.engine.with_model(&self.spec, |e| {
                let params = json!({ "model": self.spec.model, "texts": batch_texts, "normalize": true, "prefix": prefix });
                let r = e.call(method::EMBED, params, None, &mut |_| {}, Duration::from_mins(2))?;
                decode(&r)
            })?;
            if vecs.len() != batch.len() {
                return Err(EngineError::Failed("the engine returned the wrong number of vectors".into()));
            }
            let mut c = self.cache();
            for (&i, v) in batch.iter().zip(vecs) {
                c.put(keys[i], &v);
                out[i] = Some(v);
            }
            if c.unsaved >= SAVE_AFTER_NEW_VECTORS {
                c.save();
            }
        }
        Ok(out.into_iter().map(Option::unwrap_or_default).collect())
    }
}

fn decode(r: &Value) -> Result<Vec<Vec<f32>>, EngineError> {
    let res: EmbedResult = serde_json::from_value(r.clone()).map_err(|e| EngineError::Failed(format!("bad embed reply: {e}")))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(res.vectors_f16_b64).map_err(|e| EngineError::Failed(e.to_string()))?;
    let dims = res.dims as usize;
    if dims == 0 || !bytes.len().is_multiple_of(dims * 2) {
        return Err(EngineError::Failed("bad embed reply".into()));
    }
    Ok(bytes
        .chunks_exact(dims * 2)
        .map(|row| row.as_chunks::<2>().0.iter().map(|b| half::f16::from_le_bytes([b[0], b[1]]).to_f32()).collect())
        .collect())
}

impl Drop for LocalEmbedder {
    fn drop(&mut self) {
        self.cache().save();
    }
}

impl Embedder for LocalEmbedder {
    fn name(&self) -> &str {
        &self.label
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        self.embed_with(&[text], &self.query_prefix).ok().and_then(|mut v| v.pop()).unwrap_or_default()
    }

    fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let r = self.embed_with(texts, &self.passage_prefix).map_err(|e| e.to_string());
        self.cache().save();
        r
    }
}

pub struct LocalChat {
    engine: Engine,
    spec: LoadParams,
    name: String,
    tier: Tier,
    ram_mb: u64,
    free_memory: fn() -> Option<u64>,
    files: Option<FileCheck>,
}

pub const MODEL_STOPPED: &str = "The on-device model stopped. It may have run out of memory.";

impl LocalChat {
    pub fn new(engine: Engine, entry: &CatalogEntry, setup: &LocalSetup) -> Self {
        Self {
            engine,
            spec: load_params(entry, ModelKind::Llm, setup),
            files: FileCheck::new(entry, setup),
            name: entry.display_name().to_string(),
            tier: entry.tier.unwrap_or_default(),
            ram_mb: u64::from(entry.ram_mb),
            free_memory: crate::memory::available_bytes,
        }
    }

    #[must_use]
    pub fn with_free_memory(mut self, f: fn() -> Option<u64>) -> Self {
        self.free_memory = f;
        self
    }

    pub const fn tier(&self) -> Tier {
        self.tier
    }

    fn room_to_load(&self) -> Result<(), LlmError> {
        if self.engine.snapshot().loaded.iter().any(|m| m.model == self.spec.model) {
            return Ok(());
        }
        crate::memory::check_room(&self.name, self.ram_mb, (self.free_memory)()).map_err(LlmError::Request)
    }
}

fn chat_error(e: EngineError) -> LlmError {
    match e {
        EngineError::Failed(why) if why.contains("stopped unexpectedly") || why.contains("engine stopped") => {
            LlmError::Request(MODEL_STOPPED.into())
        }
        EngineError::GaveUp(why) if why.starts_with("The on-device AI engine stopped working") => {
            LlmError::Request(format!("{MODEL_STOPPED} {why}"))
        }
        other => llm_error(other),
    }
}

fn llm_error(e: EngineError) -> LlmError {
    match e {
        EngineError::Cancelled => LlmError::Cancelled,
        EngineError::NotInstalled => {
            LlmError::NotConfigured("the on-device AI engine isn't installed; download it in Settings → AI".into())
        }
        other => LlmError::Request(other.to_string()),
    }
}

impl ChatModel for LocalChat {
    fn name(&self) -> &str {
        &self.name
    }

    fn locality(&self) -> Locality {
        Locality::Device
    }

    fn supports_tools(&self) -> bool {
        self.tier != Tier::Small
    }

    fn chat(&self, req: &ChatRequest, cancel: &CancelFlag, sink: &mut dyn FnMut(ChatEvent)) -> Result<(), LlmError> {
        let params = json!({
            "model": self.spec.model,
            "system": req.system,
            "messages": req.messages,
            "tools": if req.tools.is_empty() || !self.supports_tools() { Value::Null } else { serde_json::to_value(&req.tools).unwrap_or_default() },
            "max_tokens": req.max_tokens,
            "temperature": req.temperature,
            "json": req.json,
        });
        self.room_to_load()?;
        check_files_unless_loaded(self.files.as_ref(), &self.engine, &self.spec).map_err(llm_error)?;
        let mut reply_started = false;
        let r = self.engine.with_model(&self.spec, |e| {
            if reply_started {
                return Err(EngineError::Failed("the engine stopped in the middle of the reply".into()));
            }
            e.call(
                method::GENERATE,
                params.clone(),
                Some(cancel),
                &mut |ev| {
                    if let Some(t) = ev["delta"].as_str() {
                        reply_started = true;
                        sink(ChatEvent::Text { text: t.to_string() });
                    } else if let Some(r) = ev.get("reading") {
                        let n = |k: &str| u32::try_from(r[k].as_u64().unwrap_or(0)).unwrap_or(u32::MAX);
                        sink(ChatEvent::Reading { done: n("done"), total: n("of") });
                    } else if let Some(c) = ev.get("tool_call") {
                        reply_started = true;
                        sink(ChatEvent::ToolUse {
                            id: c["id"].as_str().unwrap_or_default().to_string(),
                            name: c["name"].as_str().unwrap_or_default().to_string(),
                            input: c.get("input").cloned().unwrap_or_else(|| json!({})),
                        });
                    }
                },
                Duration::from_mins(2),
            )
        });
        let done = r.map_err(chat_error)?;
        let usage: GenUsage = serde_json::from_value(done["usage"].clone()).unwrap_or_default();
        let stop = match usage.stop {
            StopKind::EndTurn => StopReason::EndTurn,
            StopKind::ToolUse => StopReason::ToolUse,
            StopKind::MaxTokens => StopReason::MaxTokens,
            StopKind::StopSequence => StopReason::StopSequence,
        };
        sink(ChatEvent::Done { stop, usage: Usage { input_tokens: usage.input_tokens, output_tokens: usage.output_tokens } });
        Ok(())
    }
}

pub struct LocalOcr {
    engine: Engine,
    spec: LoadParams,
    files: Option<FileCheck>,
}

impl LocalOcr {
    pub fn new(engine: Engine, entry: &CatalogEntry, setup: &LocalSetup) -> Self {
        Self { engine, spec: load_params(entry, ModelKind::Ocr, setup), files: FileCheck::new(entry, setup) }
    }

    pub fn image(&self, path: &Path, cancel: &CancelFlag) -> Result<Vec<OcrLine>, EngineError> {
        self.run(&json!({ "model_set": self.spec.model, "image_path": path.to_string_lossy() }), cancel)
    }

    pub fn pdf_page(&self, path: &Path, page: u32, cancel: &CancelFlag) -> Result<Vec<OcrLine>, EngineError> {
        let pdf = PdfPage { path: path.to_string_lossy().into_owned(), page, dpi: PDF_DPI };
        self.run(&json!({ "model_set": self.spec.model, "pdf": pdf }), cancel)
    }

    fn run(&self, params: &Value, cancel: &CancelFlag) -> Result<Vec<OcrLine>, EngineError> {
        check_files_unless_loaded(self.files.as_ref(), &self.engine, &self.spec)?;
        self.engine.with_model(&self.spec, |e| {
            let r = e.call(method::OCR, params.clone(), Some(cancel), &mut |_| {}, Duration::from_mins(2))?;
            serde_json::from_value::<OcrResult>(r).map(|r| r.lines).map_err(|e| EngineError::Failed(format!("bad OCR reply: {e}")))
        })
    }
}

pub struct LocalTranscriber {
    engine: Engine,
    spec: LoadParams,
    files: Option<FileCheck>,
}

impl LocalTranscriber {
    pub fn new(engine: Engine, entry: &CatalogEntry, setup: &LocalSetup) -> Self {
        Self { engine, spec: load_params(entry, ModelKind::Transcribe, setup), files: FileCheck::new(entry, setup) }
    }

    pub fn model(&self) -> &str {
        &self.spec.model
    }

    pub fn transcribe(&self, wav: &Path, language: &str, cancel: &CancelFlag) -> Result<TranscribeResult, EngineError> {
        let params = json!({ "model": self.spec.model, "audio_path": wav.to_string_lossy(), "language": language });
        check_files_unless_loaded(self.files.as_ref(), &self.engine, &self.spec)?;
        self.engine.with_model(&self.spec, |e| {
            if e.protocol().is_some_and(|p| p < TRANSCRIBE_SINCE) {
                return Err(EngineError::Failed("this engine can't transcribe; download the engine again in Settings → AI".into()));
            }
            match e.call(method::TRANSCRIBE, params.clone(), Some(cancel), &mut |_| {}, Duration::from_mins(10)) {
                Ok(r) => {
                    serde_json::from_value::<TranscribeResult>(r).map_err(|e| EngineError::Failed(format!("bad transcription reply: {e}")))
                }
                Err(EngineError::Refused { code: code::UNKNOWN_METHOD, .. }) => {
                    Err(EngineError::Failed("this engine can't transcribe; download the engine again in Settings → AI".into()))
                }
                Err(other) => Err(other),
            }
        })
    }
}

pub fn ocr_text(lines: &[OcrLine]) -> String {
    let mut v: Vec<&OcrLine> = lines.iter().filter(|l| l.text.chars().any(char::is_alphanumeric)).collect();
    v.sort_by(|a, b| {
        let (ay, by) = (a.quad[0][1].min(a.quad[1][1]), b.quad[0][1].min(b.quad[1][1]));
        ay.total_cmp(&by).then(a.quad[0][0].total_cmp(&b.quad[0][0]))
    });
    v.iter().map(|l| l.text.trim()).collect::<Vec<_>>().join("\n")
}

pub fn ocr_cache_path(cache_dir: &Path, sha256: &str) -> PathBuf {
    cache_dir.join("ocr").join(format!("{sha256}.json"))
}

pub fn read_ocr_cache(path: &Path, model: &str) -> Option<Vec<String>> {
    let mut s = String::new();
    std::fs::File::open(path).ok()?.read_to_string(&mut s).ok()?;
    let v: Value = serde_json::from_str(&s).ok()?;
    if v["format"].as_u64()? > OCR_CACHE_FORMAT || v["model"].as_str()? != model {
        return None;
    }
    Some(v["pages"].as_array()?.iter().map(|p| p.as_str().unwrap_or_default().to_string()).collect())
}

pub fn write_ocr_cache(path: &Path, model: &str, pages: &[String]) -> std::io::Result<()> {
    let text = json!({ "format": OCR_CACHE_FORMAT, "model": model, "pages": pages }).to_string();
    quire_base::fs::write_atomic(path, text.as_bytes(), quire_base::fs::Options::STATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_cache_round_trips_and_prunes_after_a_full_pass() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("vectors-m.f16");
        let mut c = F16Cache::open(Some(p.clone()), "m");
        let (a, b) = (F16Cache::key("", "a"), F16Cache::key("passage: ", "a"));
        assert_ne!(a, b, "the prefix is part of the key");
        c.put(a, &[0.5, -1.0, 0.25]);
        c.put(b, &[1.0, 0.0, 0.0]);
        c.save();
        let mut c = F16Cache::open(Some(p.clone()), "m");
        assert_eq!(c.get(a), Some(vec![0.5, -1.0, 0.25]));
        c.put(F16Cache::key("", "new"), &[0.0, 1.0, 0.0]);
        c.save();
        let c = F16Cache::open(Some(p.clone()), "m");
        assert_eq!(c.map.len(), 2, "the unused vector was dropped after a pass that used most of the cache");
        assert!(F16Cache::open(Some(p), "other-model").map.is_empty(), "another model's cache isn't read");
    }

    #[test]
    fn ocr_lines_read_top_to_bottom() {
        let line = |t: &str, x: f32, y: f32| OcrLine {
            text: t.into(),
            quad: [[x, y], [x + 10.0, y], [x + 10.0, y + 5.0], [x, y + 5.0]],
            conf: 0.9,
        };
        assert_eq!(ocr_text(&[line("second", 0.0, 20.0), line("first", 0.0, 2.0), line("-- ?", 0.0, 9.0)]), "first\nsecond");
        let dir = tempfile::tempdir().unwrap();
        let p = ocr_cache_path(dir.path(), "ab");
        write_ocr_cache(&p, "ocrs", &["page one".into()]).unwrap();
        assert_eq!(read_ocr_cache(&p, "ocrs"), Some(vec!["page one".to_string()]));
        assert_eq!(read_ocr_cache(&p, "other"), None);
    }
}
