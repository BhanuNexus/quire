// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod cache;
mod scan;
mod speller;
mod system;
mod user_dict;

use std::path::PathBuf;

pub const DICTIONARY_NOTICES: &[(&str, &str)] = &[
    ("English (US) word list", include_str!("../dictionaries/en_US.LICENSE")),
    ("English (UK) word list", include_str!("../dictionaries/en_GB.LICENSE")),
];

pub use scan::LineContext;
pub use speller::Speller;
pub use system::{BUNDLED_LANGUAGES, DictionaryInfo, DictionarySource, available_dictionaries, bundled_dictionaries, system_dictionaries};
pub use user_dict::UserDictionary;

#[derive(Debug, thiserror::Error)]
pub enum SpellError {
    #[error("no spelling dictionary for {0:?}")]
    UnknownLanguage(String),
    #[error("can't access {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{}: unsupported text encoding (expected UTF-8 or ISO-8859-1/15)", path.display())]
    Encoding { path: PathBuf },
    #[error("invalid {lang} dictionary: {message}")]
    Parse { lang: String, message: String },
}
