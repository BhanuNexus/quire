// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;

use crate::catalog::CatalogEntry;
use crate::download::Manifest;
use crate::engine::{Engine, EngineSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineReadiness {
    Ready(EngineSource),
    NeverDownloaded,
    FromAnotherVersion,
}

impl EngineReadiness {
    pub fn on_this_computer(models_dir: Option<&Path>, pinned: &CatalogEntry) -> Self {
        Self::of(Engine::find_with_source(models_dir).map(|(_, source)| source), models_dir, pinned)
    }

    fn of(found: Option<EngineSource>, models_dir: Option<&Path>, pinned: &CatalogEntry) -> Self {
        match found {
            None => Self::NeverDownloaded,
            Some(EngineSource::Downloaded) => {
                let is_the_pinned_one = !pinned.is_pinned() || models_dir.is_some_and(|d| Manifest::load(d).is_installed(d, pinned));
                if is_the_pinned_one { Self::Ready(EngineSource::Downloaded) } else { Self::FromAnotherVersion }
            }
            Some(source) => Self::Ready(source),
        }
    }

    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ENGINE_ID, engine_entry};
    use crate::download::{Installed, installed_path};

    fn pinned_to(hash_digit: &str) -> CatalogEntry {
        engine_entry("0.14.0", "test-target", &format!("{} 7000000", hash_digit.repeat(64)))
    }

    fn models_with_downloaded(entry: &CatalogEntry) -> tempfile::TempDir {
        let models = tempfile::tempdir().unwrap();
        let bin = installed_path(models.path(), entry, &entry.files[0]);
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(bin, b"engine").unwrap();
        let mut manifest = Manifest::default();
        let files = entry.files.iter().map(|f| (f.name.clone(), f.sha256.clone())).collect();
        manifest.models.insert(ENGINE_ID.into(), Installed { files, ..Installed::default() });
        manifest.save(models.path()).unwrap();
        models
    }

    #[test]
    fn an_engine_downloaded_for_another_version_is_not_ready() {
        let (old, new) = (pinned_to("a"), pinned_to("b"));
        let models = models_with_downloaded(&old);
        let readiness = |pinned| EngineReadiness::of(Some(EngineSource::Downloaded), Some(models.path()), pinned);
        assert_eq!(readiness(&old), EngineReadiness::Ready(EngineSource::Downloaded));
        assert_eq!(readiness(&new), EngineReadiness::FromAnotherVersion);
        assert_eq!(EngineReadiness::of(None, Some(models.path()), &new), EngineReadiness::NeverDownloaded);
    }

    #[test]
    fn an_engine_of_ones_own_a_packaged_one_and_an_unpinned_build_stay_ready() {
        let new = pinned_to("b");
        let models = models_with_downloaded(&pinned_to("a"));
        for source in [EngineSource::Override, EngineSource::Bundled] {
            assert_eq!(EngineReadiness::of(Some(source), Some(models.path()), &new), EngineReadiness::Ready(source));
        }
        let unpinned = engine_entry("0.14.0", "test-target", "");
        assert_eq!(
            EngineReadiness::of(Some(EngineSource::Downloaded), Some(models.path()), &unpinned),
            EngineReadiness::Ready(EngineSource::Downloaded)
        );
    }
}
