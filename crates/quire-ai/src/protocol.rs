// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 2;
pub const MIN_PROTOCOL_VERSION: u32 = 1;
pub const TRANSCRIBE_SINCE: u32 = 2;

pub mod method {
    pub const HELLO: &str = "hello";
    pub const LOAD: &str = "load";
    pub const EMBED: &str = "embed";
    pub const GENERATE: &str = "generate";
    pub const OCR: &str = "ocr";
    pub const TRANSCRIBE: &str = "transcribe";
    pub const CANCEL: &str = "cancel";
    pub const UNLOAD: &str = "unload";
    pub const SHUTDOWN: &str = "shutdown";
    pub const STATUS: &str = "status";
}

pub mod code {
    pub const UNKNOWN_METHOD: i32 = -32601;
    pub const BAD_PARAMS: i32 = -32602;
    pub const VERSION_MISMATCH: i32 = 1;
    pub const MODEL_NOT_LOADED: i32 = 2;
    pub const CANCELLED: i32 = 3;
    pub const LOAD_FAILED: i32 = 4;
    pub const FAILED: i32 = 5;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorObj {
    pub code: i32,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorObj>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Value>,
}

impl Reply {
    pub fn ok(id: u64, result: Value) -> Self {
        Self { id, result: Some(result), error: None, event: None }
    }

    pub fn err(id: u64, code: i32, message: impl Into<String>) -> Self {
        Self { id, result: None, error: Some(ErrorObj { code, message: message.into() }), event: None }
    }

    pub fn event(id: u64, event: Value) -> Self {
        Self { id, result: None, error: None, event: Some(event) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloParams {
    pub app_version: String,
    pub protocol: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResult {
    pub engine_version: String,
    pub protocol: u32,
    pub devices: Vec<String>,
    pub threads: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelKind {
    Embed,
    Llm,
    Ocr,
    Transcribe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadParams {
    pub model: String,
    pub path: String,
    pub sha256: String,
    pub kind: ModelKind,
    #[serde(default)]
    pub ctx: u32,
    #[serde(default)]
    pub idle_unload_s: u64,
    #[serde(default)]
    pub threads: u32,
    #[serde(default)]
    pub gpu: String,
    #[serde(default)]
    pub options: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadResult {
    pub loaded: bool,
    pub mem_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedParams {
    pub model: String,
    pub texts: Vec<String>,
    #[serde(default)]
    pub normalize: bool,
    #[serde(default)]
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedResult {
    pub dims: u32,
    pub vectors_f16_b64: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerateParams {
    pub model: String,
    #[serde(default)]
    pub system: String,
    pub messages: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Value>>,
    pub max_tokens: u32,
    pub temperature: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
    #[serde(default)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GenerateEvent {
    Delta { delta: String },
    ToolCall { tool_call: Value },
    Done { done: bool, usage: GenUsage },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GenUsage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    #[serde(default)]
    pub stop: StopKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    #[default]
    EndTurn,
    ToolUse,
    MaxTokens,
    StopSequence,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StatusResult {
    pub loaded: Vec<LoadedModel>,
    #[serde(default)]
    pub rss_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedModel {
    pub model: String,
    pub kind: ModelKind,
    pub mem_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfPage {
    pub path: String,
    pub page: u32,
    pub dpi: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrParams {
    pub model_set: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf: Option<PdfPage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub quad: [[f32; 2]; 4],
    pub conf: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrResult {
    pub lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscribeParams {
    pub model: String,
    pub audio_path: String,
    #[serde(default)]
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscribeResult {
    pub text: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub seconds: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_match_the_documented_shapes() {
        let req: Request = serde_json::from_str(r#"{"id":1,"method":"hello","params":{"app_version":"0.9.0","protocol":1}}"#).unwrap();
        let hello: HelloParams = serde_json::from_value(req.params).unwrap();
        assert!((MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&hello.protocol), "a protocol-1 hello is still accepted");
        let r = Reply::err(1, code::VERSION_MISMATCH, "engine 0.9.1, app 0.9.0");
        assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"id":1,"error":{"code":1,"message":"engine 0.9.1, app 0.9.0"}}"#);
        let ev: GenerateEvent = serde_json::from_str(r#"{"delta":"Ro"}"#).unwrap();
        assert_eq!(ev, GenerateEvent::Delta { delta: "Ro".into() });
        let load: LoadParams = serde_json::from_str(r#"{"model":"bge","path":"/m","sha256":"ab","kind":"embed"}"#).unwrap();
        assert_eq!((load.kind, load.ctx), (ModelKind::Embed, 0));
        let t: TranscribeParams = serde_json::from_str(r#"{"model":"whisper-base","audio_path":"/a.wav"}"#).unwrap();
        assert!(t.language.is_empty(), "{:?}", t.language);
        assert_eq!(serde_json::to_string(&ModelKind::Transcribe).unwrap(), r#""transcribe""#);
    }
}
