// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates::{self, Zoned};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossbeam_channel::Receiver;
use quire_ai::catalog::CatalogEntry;
use quire_ai::readiness::EngineReadiness;
use quire_intel::chat::CancelFlag;
use quire_vault::NotePath;

use crate::settings::Settings;
use crate::workspace::{NoticeLevel, Workspace};

#[derive(Debug, Default)]
pub struct VoiceState {
    pub can_record: bool,
    pub to_capture: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Device,
    Provider,
}

type RunFn = dyn Fn(&Path, &CancelFlag) -> Result<String, String> + Send + Sync;

#[derive(Clone)]
pub struct Transcription {
    pub place: Place,
    pub label: String,
    run: Arc<RunFn>,
}

impl std::fmt::Debug for Transcription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transcription").field("place", &self.place).field("label", &self.label).finish_non_exhaustive()
    }
}

impl Transcription {
    pub fn custom(
        place: Place,
        label: impl Into<String>,
        run: impl Fn(&Path, &CancelFlag) -> Result<String, String> + Send + Sync + 'static,
    ) -> Self {
        Self { place, label: label.into(), run: Arc::new(run) }
    }

    pub fn start(&self, wav: PathBuf) -> TranscribeJob {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let cancel = CancelFlag::new();
        let (run, c) = (Arc::clone(&self.run), cancel.clone());
        std::thread::Builder::new()
            .name("quire-voice".into())
            .spawn(move || {
                crate::dropped::unheard(tx.send(run(&wav, &c)));
            })
            .expect("the system starts a thread");
        TranscribeJob { rx, cancel, label: self.label.clone() }
    }
}

#[derive(Debug)]
pub struct TranscribeJob {
    rx: Receiver<Result<String, String>>,
    cancel: CancelFlag,
    pub label: String,
}

impl TranscribeJob {
    pub fn poll(&self) -> Option<Result<String, String>> {
        self.rx.try_recv().ok()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

pub fn unavailable_reason(settings: &Settings) -> Option<&'static str> {
    unavailable_reason_with(settings, crate::ai::installed, crate::ai::engine_readiness)
}

impl Workspace {
    pub fn transcription_unavailable_reason(&mut self) -> Option<&'static str> {
        let engine = self.engine_readiness();
        let ai = &self.features.ai;
        unavailable_reason_with(&self.settings, |model| ai.is_here(model), || engine)
    }
}

fn unavailable_reason_with(
    settings: &Settings,
    is_here: impl FnOnce(&CatalogEntry) -> bool,
    engine: impl FnOnce() -> EngineReadiness,
) -> Option<&'static str> {
    match settings.voice.transcribe.as_str() {
        "device" if !settings.ai_local.on_device() => {
            Some("Transcription on this computer is experimental: turn it on in Settings → AI → On this computer → Advanced.")
        }
        "device" => {
            let model = crate::ai::catalog().get(&settings.voice.device_model);
            if !model.is_some_and(is_here) {
                return Some("Download the speech model in Settings → AI → On this computer first.");
            }
            match engine() {
                EngineReadiness::Ready(_) => None,
                EngineReadiness::NeverDownloaded => Some("Download the on-device AI engine in Settings → AI → On this computer first."),
                EngineReadiness::FromAnotherVersion => {
                    Some("Quire was updated: download the on-device AI engine again in Settings → AI → On this computer first.")
                }
            }
        }
        "provider" if settings.ai_provider != "openai" => {
            Some("Transcription through a provider needs an OpenAI-compatible provider in Settings → AI.")
        }
        _ => None,
    }
}

pub fn transcription(settings: &Settings) -> Option<Transcription> {
    if unavailable_reason(settings).is_some() {
        return None;
    }
    let language = settings.voice.language.trim().to_string();
    match settings.voice.transcribe.as_str() {
        "device" => {
            let entry = crate::ai::catalog().get(&settings.voice.device_model)?.clone();
            let setup = crate::ai::local_setup(settings)?;
            let engine = crate::ai::engine(settings);
            let local = quire_ai::local::LocalTranscriber::new(engine, &entry, &setup);
            let label = format!("{} on this computer", entry.display_name());
            Some(Transcription::custom(Place::Device, label, move |wav, cancel| {
                local.transcribe(wav, &language, cancel).map(|r| r.text).map_err(|e| e.to_string())
            }))
        }
        "provider" => Some(provider_transcription(settings, &language)),
        _ => None,
    }
}

fn provider_transcription(settings: &Settings, language: &str) -> Transcription {
    let language = language.to_string();
    let (base, _) = crate::ai::resolved(settings);
    let key = crate::secrets::api_key(crate::secrets::store().as_ref(), "openai");
    let model = if settings.voice.provider_model.trim().is_empty() {
        "whisper-1".to_string()
    } else {
        settings.voice.provider_model.trim().to_string()
    };
    let label = format!("{model} at {}", host(&base));
    let client = quire_intel::llm::OpenAiCompatible::new(base, model.clone(), key);
    Transcription::custom(Place::Provider, label, move |wav, cancel| {
        let bytes = std::fs::read(wav).map_err(|e| e.to_string())?;
        let name = wav.file_name().map_or_else(|| "voice-note.wav".into(), |n| n.to_string_lossy().into_owned());
        if cancel.is_cancelled() {
            return Err("stopped".into());
        }
        client.transcribe(&model, &bytes, &name, &language).map_err(|e| e.to_string())
    })
}

pub fn duration_label(seconds: f32) -> String {
    let s = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

pub fn voice_note_markdown(file_name: &str, seconds: f32, transcript: Option<(&str, &str)>) -> String {
    let mut out = format!("![[{file_name}]]\n");
    if let Some((text, by)) = transcript.filter(|(t, _)| !t.trim().is_empty()) {
        write!(out, "\n> [!ai] Transcript of the {} voice note · {by}\n", duration_label(seconds)).expect("a String takes any text");
        for line in text.trim().lines() {
            out.push_str("> ");
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out
}

pub fn recording_name(now: &Zoned) -> String {
    format!("Voice note {}.wav", dates::fmt_zoned(now, "%Y-%m-%d %H%M%S"))
}

impl Workspace {
    pub fn save_recording(&mut self, samples: &[f32], rate: u32) -> Option<NotePath> {
        let vault = self.vault.clone()?;
        let pcm = quire_ai::wav::resample(samples, rate, quire_ai::wav::VOICE_RATE);
        let bytes = quire_ai::wav::encode_pcm16(&pcm, quire_ai::wav::VOICE_RATE);
        match vault.save_attachment(&recording_name(&dates::now_local()), &bytes) {
            Ok(p) => {
                self.file_cache.clear();
                Some(p)
            }
            Err(e) => {
                self.notify(NoticeLevel::Error, format!("Couldn't save the recording: {e}"));
                None
            }
        }
    }

    pub fn transcribe_attachment(&self, path: &NotePath) -> Option<TranscribeJob> {
        if crate::secure_state::ai_off(self) {
            return None;
        }
        let t = transcription(&self.settings)?;
        let file = self.attachment_path(path.file_name())?;
        Some(t.start(file))
    }

    pub fn insert_voice_note(&mut self, markdown: &str) -> Option<NotePath> {
        if let Some(p) = self.active_doc().and_then(|d| d.path.clone()) {
            let (before, text_follows) = self.active_doc().map_or(("", false), |d| {
                let s = d.selection().start();
                let at = |i: usize| d.buffer().char_at(i);
                let before = if s == 0 {
                    ""
                } else if at(s - 1) != Some('\n') {
                    "\n\n"
                } else if s >= 2 && at(s - 2) != Some('\n') {
                    "\n"
                } else {
                    ""
                };
                (before, at(s).is_some_and(|c| c != '\n'))
            });
            let mut block = format!("{before}{markdown}");
            if text_follows {
                block.push('\n');
            }
            self.insert_text(&block);
            return Some(p);
        }
        self.capture(markdown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use quire_vault::Vault;

    #[test]
    fn markdown_embeds_the_recording_and_labels_the_transcript() {
        let md =
            voice_note_markdown("Voice note 2026-11-05 153012.wav", 42.4, Some(("Buy milk.\nCall Sam.", "Whisper base on this computer")));
        assert_eq!(
            md,
            "![[Voice note 2026-11-05 153012.wav]]\n\n> [!ai] Transcript of the 0:42 voice note · Whisper base on this computer\n> Buy milk.\n> Call Sam.\n"
        );
        assert_eq!(voice_note_markdown("a.wav", 3.0, Some(("  ", "x"))), "![[a.wav]]\n");
        assert_eq!(voice_note_markdown("a.wav", 3.0, None), "![[a.wav]]\n");
        assert_eq!(duration_label(725.0), "12:05");
        assert_eq!(host("https://api.openai.com/v1"), "api.openai.com");
        assert_eq!(host("http://localhost:8080"), "localhost:8080");
    }

    #[test]
    fn transcription_is_off_until_chosen_and_device_needs_the_switch() {
        let mut s = Settings::default();
        assert!(transcription(&s).is_none(), "off by default");
        assert_eq!(unavailable_reason(&s), None);
        s.voice.transcribe = "device".into();
        s.ai_local.experimental = false;
        if !s.ai_local.on_device() {
            assert!(unavailable_reason(&s).is_some_and(|r| r.contains("experimental")));
            assert!(transcription(&s).is_none());
        }
        s.voice.transcribe = "provider".into();
        s.ai_provider = "anthropic".into();
        assert!(unavailable_reason(&s).is_some_and(|r| r.contains("OpenAI-compatible")));
        s.ai_provider = "openai".into();
        s.ai_base_url = "https://api.example.com".into();
        assert_eq!(unavailable_reason(&s), None);
        assert_eq!(transcription(&s).map(|t| (t.place, t.label)), Some((Place::Provider, "whisper-1 at api.example.com".to_string())));
    }

    #[test]
    fn a_recording_is_saved_transcribed_and_inserted() {
        let mut w = Workspace::new(Settings::default());
        w.attach_vault(Vault::in_memory(&[("Note.md", "# Note\nText")]));
        let samples = vec![0.1f32; 48_000];
        let p = w.save_recording(&samples, 48_000).unwrap();
        assert!(p.file_name().starts_with("Voice note ") && p.file_name().rsplit_once('.').is_some_and(|(_, e)| e == "wav"), "{p}");
        let bytes = w.vault().unwrap().storage().read_bytes(&p).unwrap();
        let audio = quire_ai::wav::decode(&bytes).unwrap();
        assert_eq!((audio.rate, audio.samples.len()), (16_000, 16_000), "one second at 16 kHz");
        let t = Transcription::custom(Place::Provider, "test", |_, _| Ok("Hello there.".into()));
        let job = t.start(PathBuf::from("/nowhere.wav"));
        let text = loop {
            if let Some(r) = job.poll() {
                break r.unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        w.open_note(&NotePath::new("Note.md")).unwrap();
        let md = voice_note_markdown(p.file_name(), audio.seconds(), Some((&text, &job.label)));
        assert_eq!(w.insert_voice_note(&md), Some(NotePath::new("Note.md")));
        let doc = w.active_doc().unwrap().text().to_string();
        assert!(doc.contains(&format!("![[{}]]", p.file_name())), "{doc}");
        assert!(doc.contains("> Hello there.\n\n# Note"), "a block of its own, before the text at the caret: {doc}");
    }
}
