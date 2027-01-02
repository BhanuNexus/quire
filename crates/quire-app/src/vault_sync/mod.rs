// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
pub use quire_sync::Report as SyncReport;
pub use quire_sync::SpaceInfo;
pub use quire_sync::Version as SyncVersion;
use quire_sync::folder::{self, FolderTransport};
pub use quire_sync::protocol::RevId as SyncRevId;
use quire_sync::remote::{self, ObjectStore, RemoteTransport};
use quire_sync::{
    DeviceId, Engine, HttpTransport, KdfParams, LanePos, LocalStore, RecoveryKey, Report, SpaceId, SyncState, Transport, VaultKey,
    WrappedKey,
};
use quire_vault::{NotePath, Vault};
use serde::{Deserialize, Serialize};

use crate::secrets;
use crate::workspace::{NoticeLevel, Workspace};

mod harden;
pub use harden::{
    DeviceRemoved, Hardening, SyncDevice, SyncDevices, UpgradeInfo, sync_compact_at, sync_devices_at, sync_remove_device_at,
    sync_trust_key_at, sync_upgrade_at, sync_upgrade_info_at,
};
use quire_sync::admin::SpaceAdmin;
use quire_sync::keyring::{DeviceSecret, KeySet, Pins};

mod config;
pub use config::*;
mod state;
pub use state::*;
mod journal;
mod store;
pub use store::*;
mod session;
pub use session::*;
mod worker;
pub use worker::*;
mod deletes;
pub use deletes::*;
mod setup;
pub use setup::*;
mod workspace;

#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;
