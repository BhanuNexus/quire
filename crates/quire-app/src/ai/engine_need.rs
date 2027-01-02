// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_ai::catalog::{CatalogEntry, ENGINE_ID, Purpose, human_size};
use quire_ai::readiness::EngineReadiness;

use super::{FilesHere, catalog};
use crate::settings::Settings;
use crate::workspace::Workspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFeature {
    TextInPictures,
    Writing,
    MeaningSearch,
    Transcripts,
}

impl DeviceFeature {
    const ALL: [Self; 4] = [Self::TextInPictures, Self::Writing, Self::MeaningSearch, Self::Transcripts];

    const fn without_the_engine(self) -> &'static str {
        match self {
            Self::TextInPictures => "Quire doesn't read the text in pictures and scans",
            Self::Writing => "the writing model on this computer doesn't run",
            Self::MeaningSearch => "meaning search uses the built-in index",
            Self::Transcripts => "voice notes aren't transcribed on this computer",
        }
    }

    fn model_if_on(self, settings: &Settings) -> Option<&'static CatalogEntry> {
        let local = &settings.ai_local;
        match self {
            Self::TextInPictures => local.ocr_on().then(|| catalog().of(Purpose::Ocr).next()).flatten(),
            Self::Writing => local.llm_on().then(|| catalog().get(&local.llm_model)).flatten(),
            Self::MeaningSearch => {
                (settings.embeddings == "local" && local.embeddings_on()).then(|| catalog().get(&local.embed_model)).flatten()
            }
            Self::Transcripts => {
                (settings.voice.transcribe == "device" && local.on_device()).then(|| catalog().get(&settings.voice.device_model)).flatten()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineNeed {
    readiness: EngineReadiness,
    waiting: Vec<DeviceFeature>,
}

impl EngineNeed {
    fn of(readiness: EngineReadiness, waiting: Vec<DeviceFeature>) -> Option<Self> {
        (!readiness.is_ready() && !waiting.is_empty()).then_some(Self { readiness, waiting })
    }

    pub fn words(&self) -> String {
        self.words_for_size(catalog().size_of(ENGINE_ID))
    }

    fn words_for_size(&self, bytes: u64) -> String {
        let why = match self.readiness {
            EngineReadiness::FromAnotherVersion => "The one on this computer came with another version.",
            _ => "It is a separate download, made anew for each version.",
        };
        let waiting: Vec<&str> = self.waiting.iter().map(|f| f.without_the_engine()).collect();
        let waiting = match waiting.as_slice() {
            [rest @ .., last] if !rest.is_empty() => format!("{}, and {last}", rest.join(", ")),
            other => other.concat(),
        };
        format!(
            "On-device AI needs the engine made for this version of Quire ({}). {why} Until you download it, {waiting}.",
            human_size(bytes)
        )
    }
}

fn is_any_feature_on(settings: &Settings) -> bool {
    DeviceFeature::ALL.iter().any(|f| f.model_if_on(settings).is_some())
}

fn features_with_their_model(settings: &Settings, here: &FilesHere) -> Vec<DeviceFeature> {
    DeviceFeature::ALL.into_iter().filter(|f| f.model_if_on(settings).is_some_and(|m| here.of(&m.id).installed)).collect()
}

pub(crate) fn tick(ws: &mut Workspace) {
    if ws.vault.is_some() && !ws.deferred_start && is_any_feature_on(&ws.settings) {
        ws.features.ai.files_here();
    }
}

impl Workspace {
    pub fn engine_readiness(&mut self) -> EngineReadiness {
        self.features.ai.files_here().engine
    }

    pub fn engine_need(&self) -> Option<EngineNeed> {
        let here = self.features.ai.files_here.as_ref()?;
        if !here.engine_can_be_downloaded || crate::secure_state::ai_off_applied(self) {
            return None;
        }
        EngineNeed::of(here.engine, features_with_their_model(&self.settings, here))
    }

    pub fn engine_notice_is_due(&self) -> bool {
        !self.features.ai.engine_notice_dismissed && self.engine_need().is_some()
    }

    pub const fn dismiss_engine_notice(&mut self) {
        self.features.ai.engine_notice_dismissed = true;
    }

    pub fn can_write_on_this_computer(&mut self) -> bool {
        let Some(model) = DeviceFeature::Writing.model_if_on(&self.settings) else { return false };
        let here = self.features.ai.files_here();
        here.engine.is_ready() && here.of(&model.id).installed
    }
}

#[cfg(test)]
mod tests {
    use quire_ai::engine::EngineSource;

    use super::*;

    const ENGINE_BYTES: u64 = 7_000_000;

    #[test]
    fn the_notice_says_which_engine_is_needed_and_what_waits_for_it() {
        let need = |readiness, waiting: &[DeviceFeature]| EngineNeed::of(readiness, waiting.to_vec());
        assert_eq!(
            need(EngineReadiness::FromAnotherVersion, &[DeviceFeature::TextInPictures]).unwrap().words_for_size(ENGINE_BYTES),
            "On-device AI needs the engine made for this version of Quire (7 MB). The one on this computer came with another version. \
             Until you download it, Quire doesn't read the text in pictures and scans."
        );
        let two = need(EngineReadiness::NeverDownloaded, &[DeviceFeature::TextInPictures, DeviceFeature::MeaningSearch]).unwrap();
        assert!(two.words_for_size(ENGINE_BYTES).ends_with("pictures and scans, and meaning search uses the built-in index."));
        assert_eq!(need(EngineReadiness::NeverDownloaded, &[]), None, "nothing waits for it");
        assert_eq!(need(EngineReadiness::Ready(EngineSource::Bundled), &[DeviceFeature::Writing]), None);
    }

    #[test]
    fn a_feature_waits_for_the_engine_only_when_it_is_on_and_its_model_is_here() {
        let mut settings = Settings::default();
        let ocr = catalog().of(Purpose::Ocr).next().unwrap();
        let mut here = FilesHere {
            models: std::collections::BTreeMap::new(),
            engine: EngineReadiness::NeverDownloaded,
            engine_can_be_downloaded: true,
        };
        here.models.insert(ocr.id.clone(), super::super::ModelFiles { installed: true, partial_bytes: 0 });
        assert!(features_with_their_model(&settings, &here).is_empty(), "off");
        settings.ai_local.pack = true;
        settings.ai_local.ocr = true;
        assert_eq!(features_with_their_model(&settings, &here), [DeviceFeature::TextInPictures]);
        here.models.clear();
        assert!(features_with_their_model(&settings, &here).is_empty(), "its model isn't here");
    }

    #[test]
    fn a_missing_engine_is_told_once_per_start_and_downloads_nothing_by_itself() {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(quire_vault::Vault::in_memory(&[("A.md", "a")]));
        ws.settings.ai_local.pack = true;
        ws.settings.ai_local.ocr = true;
        let ocr = catalog().of(Purpose::Ocr).next().unwrap();
        let mut here = FilesHere {
            models: std::collections::BTreeMap::new(),
            engine: EngineReadiness::FromAnotherVersion,
            engine_can_be_downloaded: true,
        };
        here.models.insert(ocr.id.clone(), super::super::ModelFiles { installed: true, partial_bytes: 0 });
        ws.features.ai.files_here = Some(here);
        tick(&mut ws);
        assert!(ws.engine_notice_is_due());
        assert!(!ws.features.ai.busy());
        ws.dismiss_engine_notice();
        tick(&mut ws);
        assert!(!ws.engine_notice_is_due(), "not again until the next start");
    }
}
