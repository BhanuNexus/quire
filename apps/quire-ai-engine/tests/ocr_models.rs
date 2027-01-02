// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::tests_outside_test_module, reason = "an integration test")]
#![cfg(feature = "models")]

use std::path::{Path, PathBuf};

use quire_ai::catalog::{Catalog, Purpose};
use quire_ai::download::{Control, Downloader};
use quire_ai::engine::{Engine, EngineConfig};
use quire_ai::local::{LocalOcr, LocalSetup, ocr_text};
use quire_intel::chat::CancelFlag;

#[test]
#[ignore = "downloads the pinned OCR models (12 MB); the weekly Real servers workflow runs it"]
fn the_pinned_models_download_and_read_printed_lines() {
    let models = tempfile::tempdir().unwrap();
    let catalog = Catalog::builtin();
    let ocr_models = catalog.of(Purpose::Ocr).next().unwrap();
    Downloader::new("").fetch(ocr_models, models.path(), &Control::new(), &mut |_| {}).unwrap();

    let engine = Engine::new(EngineConfig { path: Some(PathBuf::from(env!("CARGO_BIN_EXE_quire-ai-engine"))), ..EngineConfig::default() });
    let setup = LocalSetup {
        models_dir: models.path().to_path_buf(),
        threads: 0,
        gpu: "auto".into(),
        idle_unload_s: 300,
        fast_prompts: false,
        verify_files: true,
    };
    let picture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/printed-lines.png");
    let text = ocr_text(&LocalOcr::new(engine, ocr_models, &setup).image(&picture, &CancelFlag::new()).unwrap());

    for line in ["Minutes of the spring meeting", "The library opens at nine on Monday", "Order forty chairs before the fair"] {
        assert!(text.contains(line), "{line} missing from: {text}");
    }
}
