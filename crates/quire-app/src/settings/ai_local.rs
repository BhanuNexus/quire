// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiLocalSettings {
    pub experimental: bool,
    pub pack: bool,
    pub engine: bool,
    pub embeddings: bool,
    pub llm: bool,
    pub ocr: bool,
    pub embed_model: String,
    pub llm_model: String,
    pub threads: u32,
    pub gpu: String,
    pub idle_unload_s: u64,
    pub mirror_url: String,
    pub fast_prompts: bool,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for AiLocalSettings {
    fn default() -> Self {
        Self {
            experimental: false,
            pack: false,
            engine: false,
            embeddings: false,
            llm: false,
            ocr: false,
            embed_model: "bge-small-en-v1.5".into(),
            llm_model: String::new(),
            threads: 0,
            gpu: "auto".into(),
            idle_unload_s: 300,
            mirror_url: String::new(),
            fast_prompts: false,
            other: toml::Table::new(),
        }
    }
}

pub const EXPERIMENTAL_ENV: &str = "QUIRE_EXPERIMENTAL_ON_DEVICE";

fn env_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(EXPERIMENTAL_ENV).is_some_and(|v| v == "1"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackPick<'a> {
    Llm(&'a str),
    Ocr,
    Embed(&'a str),
}

impl AiLocalSettings {
    pub fn turn_pack_on(&mut self, picks: &[PackPick<'_>]) {
        if !self.pack && !self.experimental {
            self.llm = false;
            self.ocr = false;
            self.embeddings = false;
            self.llm_model.clear();
        }
        self.pack = true;
        self.engine = true;
        for pick in picks {
            match *pick {
                PackPick::Llm(id) => {
                    self.llm = true;
                    self.llm_model = id.to_string();
                }
                PackPick::Ocr => self.ocr = true,
                PackPick::Embed(id) => {
                    self.embeddings = true;
                    self.embed_model = id.to_string();
                }
            }
        }
    }

    pub fn on_device(&self) -> bool {
        self.experimental || env_on()
    }

    pub fn pack_on(&self) -> bool {
        self.pack || self.on_device()
    }

    pub fn embeddings_on(&self) -> bool {
        self.embeddings && self.pack_on()
    }

    pub fn llm_on(&self) -> bool {
        self.llm && self.pack_on()
    }

    pub fn ocr_on(&self) -> bool {
        self.ocr && self.pack_on()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_need_the_pack_and_only_ticked_ones_turn_on() {
        if std::env::var_os(EXPERIMENTAL_ENV).is_some() {
            return;
        }
        let old: AiLocalSettings =
            toml::from_str("experimental = false\nllm = true\nocr = true\nembeddings = true\nllm_model = \"qwen3-1.7b-q4km\"\n").unwrap();
        assert!(!old.pack && !old.llm_on() && !old.ocr_on() && !old.embeddings_on() && !old.on_device(), "nothing starts");
        let ocr_only = AiLocalSettings { pack: true, ocr: true, ..AiLocalSettings::default() };
        assert!(ocr_only.ocr_on() && !ocr_only.llm_on() && !ocr_only.embeddings_on());
        assert!(!ocr_only.on_device(), "voice on this computer still needs the experimental switch");
        let exp = AiLocalSettings { experimental: true, llm: true, ..AiLocalSettings::default() };
        assert!(exp.llm_on(), "the older switch still works");
        assert_eq!(AiLocalSettings::default().llm_model, "", "the pack dialog chooses a model");
        let text = toml::to_string(&AiLocalSettings { pack: true, ..AiLocalSettings::default() }).unwrap();
        assert!(text.contains("pack = true"));
        let back: AiLocalSettings = toml::from_str(&text).unwrap();
        assert!(back.pack);
    }

    #[test]
    fn the_pack_clears_0_13_keys_whatever_the_env_switch() {
        let mut a = ticked_under_0_13();
        a.turn_pack_on(&[PackPick::Ocr]);
        assert!(a.pack && a.ocr && !a.llm && !a.embeddings && a.llm_model.is_empty(), "{a:?}");
        let mut a = ticked_under_0_13();
        a.turn_pack_on(&[]);
        assert!(a.pack && !a.llm && !a.embeddings && a.llm_model.is_empty(), "{a:?}");
        let mut a = AiLocalSettings { experimental: true, ..ticked_under_0_13() };
        a.turn_pack_on(&[]);
        assert!(a.llm && a.embeddings && a.llm_model == "qwen3-1.7b-q4km", "the stored experimental switch made them live");
        if env_on() {
            assert!(ticked_under_0_13().on_device(), "the child runs with the switch");
            return;
        }
        assert!(std::env::var_os(EXPERIMENTAL_ENV).is_none(), "{EXPERIMENTAL_ENV} set to something other than 1");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "settings::ai_local::tests::the_pack_clears_0_13_keys_whatever_the_env_switch", "--test-threads=1"])
            .env(EXPERIMENTAL_ENV, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
    }

    fn ticked_under_0_13() -> AiLocalSettings {
        toml::from_str("experimental = false\nllm = true\nocr = false\nembeddings = true\nllm_model = \"qwen3-1.7b-q4km\"\n").unwrap()
    }

    #[test]
    fn turning_the_pack_on_wakes_only_what_was_chosen() {
        if std::env::var_os(EXPERIMENTAL_ENV).is_some() {
            return;
        }
        let mut a = ticked_under_0_13();
        a.turn_pack_on(&[PackPick::Ocr]);
        assert!(a.pack && a.engine && a.ocr_on());
        assert!(!a.llm_on() && !a.embeddings_on(), "the 0.13 choices stay asleep");
        assert_eq!(a.llm_model, "", "the old model is not the chosen one");
        let mut a = ticked_under_0_13();
        a.turn_pack_on(&[PackPick::Llm("qwen3.5-4b-q4km")]);
        assert!(a.llm_on() && !a.ocr_on() && !a.embeddings_on());
        assert_eq!(a.llm_model, "qwen3.5-4b-q4km");
        a.turn_pack_on(&[PackPick::Ocr]);
        assert!(a.llm_on() && a.ocr_on() && a.llm_model == "qwen3.5-4b-q4km");
        a.turn_pack_on(&[PackPick::Embed("bge-small-en-v1.5")]);
        assert!(a.embeddings_on() && a.embed_model == "bge-small-en-v1.5");
        let mut a = AiLocalSettings { experimental: true, ..ticked_under_0_13() };
        a.turn_pack_on(&[PackPick::Ocr]);
        assert!(a.llm_on() && a.embeddings_on() && a.llm_model == "qwen3-1.7b-q4km", "the experimental switch made them live");
        let mut a = ticked_under_0_13();
        a.turn_pack_on(&[]);
        assert!(a.pack && !a.llm_on() && !a.ocr_on() && !a.embeddings_on());
    }
}
