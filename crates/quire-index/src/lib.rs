// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Derived, rebuildable knowledge about the vault.
//!
//! [`Index`] is a plain synchronous data structure (easy to test).
//! [`IndexService`] runs it as a single-writer actor on a worker thread and
//! shares a read model behind an `RwLock`, so the UI reads without waiting
//! for parsing and never blocks typing on indexing.

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod actor;
pub mod attach;
pub mod background;
pub mod chunk;
mod codec;
mod derived;
mod fulltext;
mod fuzzy;
mod graph;
mod hybrid;
mod index;
pub mod joined;
#[cfg(test)]
mod measure;
mod plain;
mod record;
// 0.12: typed links and the hierarchy.
pub mod relations;
pub mod scope;
mod sections;
pub mod semantic;
pub mod store;
mod terms;
pub mod tokenize;
pub mod views;

pub use actor::{CacheWrites, EmbedderSetup, IndexMsg, IndexService, IndexStatus, LoadReport, Scoped, vault_folder};
pub use attach::{AttachmentKind, AttachmentText, TextSource};
pub use fulltext::{DocId, FullText, Query, SearchHit};
pub use fuzzy::QuickOpenHit;
pub use graph::{Backlink, Direction, LinkGraph};
pub use hybrid::HybridHit;
pub use index::Index;
pub use plain::Plain;

/// Which notes a search may return, for a caller that may not see every
/// note (an agent): a search over the notes it accepts, so the others take
/// no places in the results.
pub type Keep<'a> = &'a dyn Fn(&quire_vault::NotePath) -> bool;
pub use joined::{CrossLinks, Joined};
pub use record::NoteRecord;
pub use relations::{Dendron, Hier, LinkConfig, Relation, Relations, TrailMode, TypeStyle};
pub use scope::{DocStats, MAX_SCOPES, Scope, ScopeKey, ScopeRead, Visible, visible};
pub use sections::{SearchFilters, SearchKind, SectionHit};
pub use terms::TermId;
