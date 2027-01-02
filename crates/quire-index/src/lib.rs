// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod actor;
pub mod attach;
pub mod background;
pub mod chunk;
mod codec;
mod corrections;
mod derived;
mod emphasis;
mod fulltext;
mod fuzzy;
mod graph;
mod hybrid;
mod index;
pub mod joined;
#[cfg(test)]
mod measure;
mod plain;
mod plan;
mod record;
pub mod relations;
pub mod scope;
mod sections;
pub mod semantic;
pub mod store;
mod terms;
pub mod tokenize;
pub mod views;
mod words;

pub use actor::{CacheWrites, EmbedderSetup, IndexMsg, IndexService, IndexStatus, LoadReport, Scoped, vault_folder};
pub use attach::{AttachmentKind, AttachmentText, TextSource};
pub use corrections::Correction;
pub use fulltext::{DocId, FullText, Query, SearchHit};
pub use fuzzy::{NameMatch, QuickOpenHit};
pub use graph::{Backlink, Direction, LinkGraph};
pub use hybrid::HybridHit;
pub use index::Index;
pub use plain::Plain;

pub type Keep<'a> = &'a dyn Fn(&quire_vault::NotePath) -> bool;
pub use joined::{CrossLinks, Joined};
pub use record::NoteRecord;
pub use relations::{Dendron, Hier, LinkConfig, Relation, Relations, TrailMode, TypeStyle};
pub use scope::{DocStats, MAX_SCOPES, Scope, ScopeKey, ScopeRead, Visible, visible};
pub use sections::{SearchFilters, SearchKind, SectionHit};
pub use terms::{TermCounts, TermId, TermSet};
