// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};

use base64::Engine as _;
use quire_agent::{Actor, AgentStore, SubmitOutcome, SystemClock};
use quire_app::known_vaults::{self, KnownVault};
use quire_app::vault::{NotePath, Vault};
use quire_import::web::{self, Article, FetchOptions, HttpUrl, WebError};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::capture::{self, CaptureError, Options};

pub const PROTOCOL: u32 = 1;
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_BYTES_PER_CLIP: usize = 40 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Request {
    Hello {},
    Clip { vault: String, url: String, title: Option<String>, html: String, selection: Option<String> },
    Image { src: String, data: String },
    Save {},
    Open { vault: String, path: String },
}

struct Refusal {
    code: &'static str,
    message: String,
}

impl Refusal {
    fn new(code: &'static str, message_for_the_person: impl Into<String>) -> Self {
        Self { code, message: message_for_the_person.into() }
    }
}

impl From<WebError> for Refusal {
    fn from(e: WebError) -> Self {
        Self::from(CaptureError::Web(e))
    }
}

impl From<CaptureError> for Refusal {
    fn from(e: CaptureError) -> Self {
        let code = match &e {
            CaptureError::Web(w) => w.code(),
            CaptureError::Write(_) => "not_saved",
        };
        let text = e.to_string();
        let mut chars = text.chars();
        let sentence: String = chars.next().into_iter().flat_map(char::to_uppercase).chain(chars).collect();
        Self::new(code, format!("{}.", sentence.trim_end_matches('.')))
    }
}

struct PendingClip {
    vault: KnownVault,
    url: HttpUrl,
    article: Article,
    title: Option<String>,
    wanted: Vec<String>,
    images: HashMap<String, Vec<u8>>,
    image_bytes: usize,
}

pub struct Host<'a> {
    pub vaults: Vec<KnownVault>,
    pub fetch: FetchOptions,
    pub show_note: &'a dyn Fn(&KnownVault, &NotePath) -> Result<(), String>,
}

pub fn answer_until_hang_up(host: &Host<'_>, mut input: impl Read, mut output: impl Write) -> std::io::Result<()> {
    let mut pending = None;
    while let Some(message) = read_message_unless_hung_up(&mut input)? {
        let answer = serde_json::from_slice(&message)
            .map_err(|e| {
                Refusal::new(
                    "bad_message",
                    format!("Quire didn't understand the browser extension. Update both to the newest version ({e})."),
                )
            })
            .and_then(|request| answer(host, request, &mut pending));
        match answer {
            Ok(None) => {}
            Ok(Some(reply)) => write_message(&mut output, &reply)?,
            Err(refusal) => {
                pending = None;
                write_refusal(&mut output, refusal.code, &refusal.message)?;
            }
        }
    }
    Ok(())
}

pub fn write_refusal(output: &mut impl Write, code: &str, message: &str) -> std::io::Result<()> {
    write_message(output, &json!({"type": "error", "code": code, "message": message}))
}

fn answer(host: &Host<'_>, request: Request, pending: &mut Option<PendingClip>) -> Result<Option<Value>, Refusal> {
    match request {
        Request::Hello {} => Ok(Some(json!({
            "type": "hello",
            "version": PROTOCOL,
            "quire": env!("CARGO_PKG_VERSION"),
            "vaults": host.vaults.iter().map(|v| json!({"id": v.id, "name": v.name})).collect::<Vec<_>>(),
            "folder": Options::default().folder,
        }))),
        Request::Clip { vault, url, title, html, selection } => {
            let vault = find_vault(host, &vault)?.clone();
            let (url, article) = web::article_from_browser(&url, &html, selection.as_deref(), &host.fetch)?;
            let wanted = web::image_sources(&article, host.fetch.max_images);
            let reply = json!({"type": "images", "srcs": wanted});
            *pending = Some(PendingClip { vault, url, article, title, wanted, images: HashMap::new(), image_bytes: 0 });
            Ok(Some(reply))
        }
        Request::Image { src, data } => {
            if let Some(clip) = pending {
                keep_image_if_wanted(clip, src, &data);
            }
            Ok(None)
        }
        Request::Save {} => {
            let clip = pending.take().ok_or_else(|| Refusal::new("bad_message", "There is no page to save. Try again."))?;
            save(host, clip).map(Some)
        }
        Request::Open { vault, path } => {
            let vault = find_vault(host, &vault)?;
            (host.show_note)(vault, &NotePath::new(path)).map_err(|e| Refusal::new("not_opened", e))?;
            Ok(Some(json!({"type": "opened"})))
        }
    }
}

fn find_vault<'a>(host: &'a Host<'_>, wanted: &str) -> Result<&'a KnownVault, Refusal> {
    known_vaults::find_by_id_or_name(&host.vaults, wanted)
        .ok_or_else(|| Refusal::new("no_vault", "That vault isn't on this computer any more. Open it in Quire once, then try again."))
}

fn keep_image_if_wanted(clip: &mut PendingClip, src: String, data: &str) {
    if !clip.wanted.contains(&src) || clip.image_bytes + data.len() * 3 / 4 > MAX_IMAGE_BYTES_PER_CLIP {
        return;
    }
    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
        clip.image_bytes += bytes.len();
        clip.images.insert(src, bytes);
    }
}

fn save(host: &Host<'_>, mut clip: PendingClip) -> Result<Value, Refusal> {
    let vault = open_vault(&clip.vault)?;
    let store = AgentStore::open(&vault, quire_app::device::this_device(), std::sync::Arc::new(SystemClock));
    let actor = Actor::import("clip", &store.device().id);
    let captured = web::with_images(clip.url, clip.article, &host.fetch, &mut |src| clip.images.remove(src));
    let options = Options { title: clip.title, ..Options::default() };
    let done = capture::save(&vault, &store, &actor, &captured, &options)?;
    let status = match done.outcome {
        SubmitOutcome::Applied { .. } => "saved",
        SubmitOutcome::Proposed { .. } => "suggested",
    };
    Ok(json!({"type": "saved", "path": done.path, "status": status, "images": done.images, "warnings": done.warnings}))
}

fn open_vault(vault: &KnownVault) -> Result<Vault, Refusal> {
    quire_app::secure_state::open_vault(&vault.path).map_err(|e| Refusal::new("no_vault", format!("Quire can't open {}: {e}", vault.name)))
}

fn read_message_unless_hung_up(input: &mut impl Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let length = u32::from_ne_bytes(length) as usize;
    if length > MAX_MESSAGE_BYTES {
        return Err(std::io::Error::new(ErrorKind::InvalidData, "a message from the browser is too long"));
    }
    let mut message = Vec::new();
    input.take(length as u64).read_to_end(&mut message)?;
    Ok((message.len() == length).then_some(message))
}

fn write_message(output: &mut impl Write, message: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    let length = u32::try_from(bytes.len()).map_err(std::io::Error::other)?;
    output.write_all(&length.to_ne_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const CLOSED_PORT: &str = "http://127.0.0.1:1";
    const PROSE: &str = "<p>Ropes store text in a tree, so an edit in the middle of a long note costs little, whatever its length.</p>";

    fn png() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
            .unwrap()
    }

    fn talk(root: &std::path::Path, requests: &[Value]) -> Vec<Value> {
        let opened = RefCell::new(Vec::new());
        let host = Host {
            vaults: vec![KnownVault::new(root)],
            fetch: FetchOptions { proxy: Some(CLOSED_PORT.into()), ..FetchOptions::default() },
            show_note: &|_, path| {
                opened.borrow_mut().push(path.to_string());
                Ok(())
            },
        };
        let mut input = Vec::new();
        for r in requests {
            write_message(&mut input, r).unwrap();
        }
        let mut output = Vec::new();
        answer_until_hang_up(&host, input.as_slice(), &mut output).unwrap();
        let mut rest = output.as_slice();
        std::iter::from_fn(|| read_message_unless_hung_up(&mut rest).unwrap()).map(|m| serde_json::from_slice(&m).unwrap()).collect()
    }

    #[test]
    fn a_clip_is_saved_like_a_captured_page() {
        let dir = tempfile::tempdir().unwrap();
        let vault = KnownVault::new(dir.path());
        let page = "http://127.0.0.1:1/wiki/ropes";
        let src = "http://127.0.0.1:1/r.png";
        let html =
            format!("<html><head><title>Ropes</title></head><body><article>{}<img src=/r.png></article></body></html>", PROSE.repeat(6));
        let data = base64::engine::general_purpose::STANDARD.encode(png());
        let replies = talk(
            dir.path(),
            &[
                json!({"type": "hello", "version": 1}),
                json!({"type": "clip", "vault": vault.id, "url": page, "title": "My ropes", "html": html, "selection": null}),
                json!({"type": "image", "src": "http://127.0.0.1:1/other.png", "data": data}),
                json!({"type": "image", "src": src, "data": data}),
                json!({"type": "save"}),
            ],
        );
        assert_eq!(replies[0]["vaults"], json!([{"id": vault.id, "name": vault.name}]));
        assert_eq!(replies[1], json!({"type": "images", "srcs": [src]}));
        assert_eq!((&replies[2]["status"], &replies[2]["images"]), (&json!("saved"), &json!(1)), "{}", replies[2]);
        let path = replies[2]["path"].as_str().unwrap();
        assert!(path.starts_with("raw/") && path.ends_with("My ropes.md"), "{path}");
        let note = std::fs::read_to_string(dir.path().join(path)).unwrap();
        assert!(note.contains("trust: untrusted") && note.contains(page) && note.contains("![[r.png]]"), "{note}");

        let vault = quire_app::secure_state::open_vault(dir.path()).unwrap();
        let store = AgentStore::open(&vault, quire_app::device::this_device(), std::sync::Arc::new(SystemClock));
        let (actor, _) = store.last_actor(&NotePath::new(path)).unwrap();
        assert_eq!(actor.id, "import:clip");
    }

    #[test]
    fn refusals_are_sentences_and_write_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let id = KnownVault::new(dir.path()).id;
        let clip = |vault: &str, url: &str, html: &str| json!({"type": "clip", "vault": vault, "url": url, "html": html});
        let replies = talk(
            dir.path(),
            &[
                clip("/etc", "https://example.org/", PROSE),
                clip(&id, "file:///etc/passwd", PROSE),
                clip(&id, "https://example.org/", "<body></body>"),
                json!({"type": "save"}),
                json!({"type": "delete", "path": "a.md"}),
            ],
        );
        let codes: Vec<&str> = replies.iter().map(|r| r["code"].as_str().unwrap()).collect();
        assert_eq!(codes, ["no_vault", "invalid_args", "empty", "bad_message", "bad_message"]);
        assert_eq!(replies[2]["message"], "There is no text here to save.");
        assert!(!dir.path().join("raw").exists());
    }

    #[test]
    fn a_cut_off_or_oversized_message_ends_the_talk() {
        assert!(read_message_unless_hung_up(&mut [9_u8, 0, 0, 0, b'{'].as_slice()).unwrap().is_none());
        assert!(read_message_unless_hung_up(&mut u32::MAX.to_ne_bytes().as_slice()).is_err());
    }
}
