// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod buffer;
mod change;
pub mod diff;
mod history;
pub mod merge;
pub mod motion;
pub mod multi;
mod selection;
pub mod vim;

pub use buffer::Buffer;
pub use change::{Assoc, Change, LineDelta, Transaction, TransactionError};
pub use history::{EditKind, History, UndoStep};
pub use merge::Region;
pub use selection::Selection;
