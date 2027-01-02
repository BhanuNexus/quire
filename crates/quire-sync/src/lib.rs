// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]
#![warn(clippy::let_underscore_must_use, clippy::map_err_ignore)]

pub mod admin;
pub mod bases;
pub mod compact;
pub mod crypto;
pub mod engine;
pub mod folder;
#[cfg(feature = "http")]
pub mod http;
pub mod keyring;
pub mod names;
pub mod protocol;
#[cfg(feature = "remote")]
pub mod remote;
pub mod transport;

pub use bases::{Bases, MemoryBases, Print, Stamp};
pub use crypto::{CryptoError, KdfParams, Keys, RecoveryKey, VaultKey, WrappedKey};
pub use engine::{
    DELETE_WINDOW_MS, DeleteMark, Engine, LocalStore, MANY_DELETES, MANY_SETTINGS_DELETES, MAX_DELETE_MARKS, MemoryStore, Report, Skipped,
    SyncError, SyncState, Tracked, Version,
};
pub use folder::{FolderSpaceInfo, FolderTransport, min_reader, raise_min_reader};
#[cfg(feature = "http")]
pub use http::{HttpTransport, Negotiated, SpaceInfo};
pub use keyring::{DeviceRecord, DeviceSecret, EpochRecord, KeySet, Pins};
pub use protocol::{ActorRef, Content, DeviceId, FileId, LanePos, PROTOCOL, PushOutcome, RevId, Revision, Sealing, ServerInfo, SpaceId};
pub use transport::{BatchOutcome, BatchReply, MemoryServer, Transport, TransportError};
