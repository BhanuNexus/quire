// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]
#![warn(clippy::let_underscore_must_use, clippy::map_err_ignore)]

pub mod actor;
pub mod approval;
pub mod change;
pub mod contract;
mod false_claims;
pub mod fence;
pub mod ids;
pub mod inbox;
pub mod instructions;
pub mod ledger;
pub mod lint;
mod ops;
mod origin;
mod origin_index;
mod origin_store;
pub mod policy;
pub mod policy_edit;
pub mod proposal;
pub mod revert;
pub mod review;
mod session_report;
mod sessions;
pub mod shared;
mod statement;
mod store;
mod submit;
mod tool_watch;
mod vault_path;
mod visibility;
pub mod watch;

pub use actor::{Actor, ActorKind, ClientInfo, Clock, DeviceInfo, FixedClock, Op, Provenance, SourceRef, SystemClock, Trust, Via};
pub use change::{Change, ChangeSet, SubmitOutcome, Violation, WriteError};
pub use false_claims::{Doubt, FalseClaim, Resting};
pub use ids::{BatchId, ProposalId, RunId};
pub use inbox::{InboxItem, InboxStore};
pub use ledger::{LedgerEntry, LedgerQuery};
pub use ops::{DecideError, EXPIRE_AFTER_MS, PURGE_AFTER_MS, ResolveReport};
pub use origin::{How, Link, Made, OriginRecord, has_a_statement_with};
pub use origin_index::{CheckReceipt, Dependent, KnownSource, RestsBy, StatementOrigin, StatementTrust};
pub use origin_store::SourcesRead;
pub use policy::{Mode, OpKind, Policy};
pub use proposal::{
    ChangeOp, ChangeState, Decided, Hunk, HunkAction, HunkDecision, Proposal, ProposalFilter, ProposalStatus, ProposalSummary, Review,
};
pub use quire_vault::ContentHash;
pub use revert::{RevertAction, RevertPlan, RevertReport, RevertSelector, RevertStep};
pub use session_report::{ChangeKind, NoteChange};
pub use sessions::{ChangedBy, Session, SessionReport};
pub use shared::{ImportReport, device_label};
pub use statement::{Statement, StatementId, statements};
pub use store::{AgentStore, PolicyState};
pub use tool_watch::{ToolCall, ToolEnd};
pub use vault_path::{Resolved, canonical_path, resolve_at, resolve_in, vault_file, vault_file_at};
pub use visibility::{Predicate, Visibility};

#[cfg(test)]
mod honest_tests;
#[cfg(test)]
mod origin_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod shared_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_watch_tests;
