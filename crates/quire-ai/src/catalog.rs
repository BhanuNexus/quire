// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

pub const CATALOG_FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    Engine,
    Embed,
    Llm,
    Ocr,
    Transcribe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Small,
    #[default]
    Balanced,
    Better,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogFile {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

impl CatalogFile {
    pub fn is_pinned(&self) -> bool {
        self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit()) && self.size > 0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub purpose: Purpose,
    pub label: String,
    #[serde(default)]
    pub model_name: String,
    pub files: Vec<CatalogFile>,
    pub licence: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub attribution: String,
    pub ram_mb: u32,
    #[serde(default)]
    pub min_ram_gb: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dims: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pooling: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub passage_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl CatalogEntry {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    pub fn is_pinned(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(CatalogFile::is_pinned)
    }

    pub fn display_name(&self) -> &str {
        if self.model_name.is_empty() { &self.label } else { &self.model_name }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub format: u32,
    #[serde(default, rename = "model")]
    pub models: Vec<CatalogEntry>,
}

pub const ENGINE_ID: &str = "engine";

pub const TARGET: &str = env!("QUIRE_AI_TARGET");

const ENGINE_PIN: &str = env!("QUIRE_AI_ENGINE_PIN");

pub const BINARY_SHA256: &str = "binary_sha256";

const BUNDLED_ENGINE_SHA256: &str = env!("QUIRE_AI_BUNDLED_ENGINE_SHA256");

pub fn bundled_engine_sha256() -> Option<&'static str> {
    is_sha256(BUNDLED_ENGINE_SHA256).then_some(BUNDLED_ENGINE_SHA256)
}

pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub const RELEASES: &str = "https://github.com/BhanuNexus/quire/releases/download";

impl Catalog {
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if c.format > CATALOG_FORMAT {
            return Err(format!("catalog format {} is newer than {CATALOG_FORMAT}", c.format));
        }
        Ok(c)
    }

    pub fn builtin() -> Self {
        let mut c = Self::parse(include_str!("catalog.toml")).unwrap_or(Self { format: CATALOG_FORMAT, models: Vec::new() });
        c.models.insert(0, this_versions_engine());
        c
    }

    pub fn get(&self, id: &str) -> Option<&CatalogEntry> {
        self.models.iter().find(|m| m.id == id)
    }

    pub fn size_of(&self, id: &str) -> u64 {
        self.get(id).map_or(0, CatalogEntry::size)
    }

    pub fn of(&self, purpose: Purpose) -> impl Iterator<Item = &CatalogEntry> {
        self.models.iter().filter(move |m| m.purpose == purpose)
    }
}

pub fn this_versions_engine() -> CatalogEntry {
    engine_entry(env!("CARGO_PKG_VERSION"), TARGET, ENGINE_PIN)
}

pub fn engine_entry(version: &str, target: &str, pin: &str) -> CatalogEntry {
    let mut parts = pin.split_whitespace();
    let sha256 = parts.next().unwrap_or_default().to_ascii_lowercase();
    let size = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut other = toml::Table::new();
    if let Some(bin) = parts.next() {
        other.insert(BINARY_SHA256.into(), bin.to_ascii_lowercase().into());
    }
    let asset = format!("quire-ai-engine-{target}.gz");
    CatalogEntry {
        id: ENGINE_ID.into(),
        purpose: Purpose::Engine,
        label: "Engine".into(),
        model_name: "Quire AI engine".into(),
        files: vec![CatalogFile { name: asset.clone(), url: format!("{RELEASES}/v{version}/{asset}"), sha256, size }],
        licence: "AGPL-3.0-or-later".into(),
        attribution: String::new(),
        ram_mb: 30,
        min_ram_gb: 0,
        dims: None,
        tier: None,
        pooling: String::new(),
        query_prefix: String::new(),
        passage_prefix: String::new(),
        repo: "BhanuNexus/quire".into(),
        revision: format!("v{version}"),
        other,
    }
}

pub fn human_size(bytes: u64) -> String {
    const MB: f64 = 1_000_000.0;
    let mb = bytes as f64 / MB;
    if mb >= 1000.0 {
        let gb = mb / 1000.0;
        if gb >= 10.0 {
            format!("{gb:.0} GB")
        } else {
            let s = format!("{gb:.2}");
            format!("{} GB", s.trim_end_matches('0').trim_end_matches('.'))
        }
    } else if mb >= 1.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{:.0} KB", (bytes as f64 / 1000.0).max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_has_every_documented_model() {
        let c = Catalog::builtin();
        assert_eq!(c.models[0].id, ENGINE_ID);
        for id in [
            "bge-small-en-v1.5",
            "multilingual-e5-small",
            "qwen3-0.6b-q8",
            "qwen3-1.7b-q4km",
            "qwen3-4b-q4km",
            "qwen3.5-4b-q4km",
            "qwen3.5-9b-q4km",
            "ocrs",
            "whisper-tiny",
            "whisper-base",
            "whisper-small",
        ] {
            let m = c.get(id).unwrap_or_else(|| panic!("{id} missing"));
            assert!(!m.files.is_empty(), "{id}");
            assert!(m.files.iter().all(|f| f.url.starts_with("https://")), "{id}");
            assert!(!m.licence.is_empty(), "{id}");
        }
        assert_eq!(c.get("qwen3-0.6b-q8").unwrap().tier, Some(Tier::Small));
        assert_eq!(c.get("qwen3-4b-q4km").unwrap().tier, Some(Tier::Better));
        let (q4, q9) = (c.get("qwen3.5-4b-q4km").unwrap(), c.get("qwen3.5-9b-q4km").unwrap());
        assert_eq!((q4.min_ram_gb, q9.min_ram_gb, q4.tier, q9.tier), (8, 16, Some(Tier::Better), Some(Tier::Better)));
        assert_eq!(c.get("bge-small-en-v1.5").unwrap().dims, Some(384));
        assert!(c.get("ocrs").unwrap().attribution.contains("HierText"));
        assert_eq!(c.of(Purpose::Transcribe).count(), 3);
        for m in c.of(Purpose::Transcribe) {
            let names: Vec<&str> = m.files.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, ["model.safetensors", "config.json", "tokenizer.json"], "{}", m.id);
        }
        for m in c.models.iter().filter(|m| m.files[0].url.starts_with("https://huggingface.co/")) {
            assert!(m.files[0].url.contains(&format!("{}/resolve/{}/", m.repo, m.revision)), "{}", m.id);
        }
    }

    #[test]
    fn entries_parse_and_pins_are_checked() {
        let c = Catalog::parse(
            r#"format = 1
[[model]]
id = "bge-small-en-v1.5"
purpose = "embed"
label = "English"
licence = "MIT"
ram_mb = 250
dims = 384
revision = "5c38ec7c"
custom = "kept"
[[model.files]]
name = "model.safetensors"
url = "https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/5c38ec7c/model.safetensors"
sha256 = "00"
size = 133466304
"#,
        )
        .unwrap();
        assert_eq!(c.size_of("bge-small-en-v1.5"), 133_466_304);
        let m = c.get("bge-small-en-v1.5").unwrap();
        assert_eq!(m.other["custom"].as_str(), Some("kept"));
        assert!(!m.is_pinned(), "a short hash is not a pin");
        assert!(Catalog::parse("format = 2").is_err());
        let e = engine_entry("0.9.0", "x86_64-unknown-linux-gnu", &format!("{} 1234 {}", "A".repeat(64), "b".repeat(64)));
        assert!(e.is_pinned());
        assert_eq!(e.other[BINARY_SHA256].as_str(), Some("b".repeat(64).as_str()));
        assert_eq!(
            e.files[0].url,
            "https://github.com/BhanuNexus/quire/releases/download/v0.9.0/quire-ai-engine-x86_64-unknown-linux-gnu.gz"
        );
        assert!(!engine_entry("0.9.0", "t", "").is_pinned());
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(human_size(133_466_304), "133 MB");
        assert_eq!(human_size(1_100_000_000), "1.1 GB");
        assert_eq!(human_size(2_500_000_000), "2.5 GB");
        assert_eq!(human_size(1_000_000_000), "1 GB");
        assert_eq!(human_size(13_000_000), "13 MB");
        assert_eq!(human_size(12_345_678_900), "12 GB");
    }
}
