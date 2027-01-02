// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    let dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let read = |name: &str, fields: usize| {
        let file = dir.join(name);
        println!("cargo:rerun-if-changed={}", file.display());
        let pin = std::fs::read_to_string(&file).unwrap_or_default();
        pin.split_whitespace().take(fields).collect::<Vec<_>>().join(" ")
    };
    println!("cargo:rustc-env=QUIRE_AI_ENGINE_PIN={}", read(&format!("engine.sha256.{target}"), 3));
    println!("cargo:rustc-env=QUIRE_AI_BUNDLED_ENGINE_SHA256={}", read("engine.bundled.sha256", 1));
    println!("cargo:rustc-env=QUIRE_AI_TARGET={target}");
}
