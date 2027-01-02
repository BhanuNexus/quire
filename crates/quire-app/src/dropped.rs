// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! The errors this crate drops on purpose, one function per reason. Anything
//! the person would miss is told instead ([`crate::Workspace::notify`]).

/// A message to someone who may have stopped listening: the vault closed, a
/// newer request took over, the thread ended. Nobody waits for it any more.
#[expect(clippy::let_underscore_must_use, clippy::needless_pass_by_value, reason = "the receiver is gone, and with it whoever wanted this")]
pub(crate) fn unheard<E>(sent: Result<(), E>) {
    let _ = sent;
}

/// Removing a file nothing reads any more.
#[expect(clippy::let_underscore_must_use, clippy::needless_pass_by_value, reason = "a leftover file costs only its space on the disk")]
pub(crate) fn leftover<E>(removed: Result<(), E>) {
    let _ = removed;
}

/// Writing something Quire can work out again.
#[expect(
    clippy::let_underscore_must_use,
    clippy::needless_pass_by_value,
    reason = "a cache that can't be written costs the time to make it again"
)]
pub(crate) fn cache<E>(written: Result<(), E>) {
    let _ = written;
}

/// Removing a finding that no longer holds from the inbox.
#[expect(clippy::let_underscore_must_use, clippy::needless_pass_by_value, reason = "it stays listed, and the next check removes it")]
pub(crate) fn finding(resolved: Result<(), String>) {
    let _ = resolved;
}
