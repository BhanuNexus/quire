// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs::{DirBuilder, File, OpenOptions, Permissions, TryLockError};
use std::io::{ErrorKind, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const ONLY_THIS_USER: u32 = 0o700;
const LONGEST_SOCKET_PATH_EVERYWHERE: usize = 103;
const NAME_LENGTH: usize = 16;
const SETTINGS_FROM_THE_ENVIRONMENT: [&str; 7] =
    ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "NO_PROXY", "TZ"];
const OWN_SETTINGS_PREFIX: &str = "QUIRE_";

#[derive(Debug, Clone)]
pub struct MeetingPoint {
    name: String,
    socket: PathBuf,
    lock: PathBuf,
}

impl MeetingPoint {
    pub fn of_this_program(vault: &Path) -> std::io::Result<Self> {
        let config = quire_app::settings::config_dir().ok_or_else(|| std::io::Error::other("no config folder on this system"))?;
        let mut alike = this_build()?;
        let mut settings: Vec<_> = std::env::vars_os().filter(|(name, _)| changes_answers(&name.to_string_lossy())).collect();
        settings.sort_unstable();
        for (name, value) in &settings {
            alike.extend([name.as_bytes(), value.as_bytes()].map(<[u8]>::to_vec));
        }
        Self::in_folder(&config.join("run"), vault, &alike)
    }

    pub(super) fn in_folder(folder: &Path, vault: &Path, alike: &[Vec<u8>]) -> std::io::Result<Self> {
        let mut said = vault.canonicalize()?.as_os_str().as_bytes().to_vec();
        for part in alike {
            said.extend(part.len().to_le_bytes());
            said.extend(part);
        }
        DirBuilder::new().recursive(true).mode(ONLY_THIS_USER).create(folder)?;
        std::fs::set_permissions(folder, Permissions::from_mode(ONLY_THIS_USER))?;
        let name: String = quire_base::enc::sha256_hex(&said).chars().take(NAME_LENGTH).collect();
        let socket = folder.join(format!("{name}.sock"));
        if socket.as_os_str().len() > LONGEST_SOCKET_PATH_EVERYWHERE {
            return Err(std::io::Error::other("the config folder's path is too long for a socket"));
        }
        Ok(Self { socket, lock: folder.join(format!("{name}.lock")), name })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn connect(&self) -> std::io::Result<UnixStream> {
        UnixStream::connect(&self.socket)
    }

    pub(super) fn occupy(&self) -> std::io::Result<Option<Occupied>> {
        let mut lock = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&self.lock)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        lock.set_len(0)?;
        write!(lock, "{}", std::process::id())?;
        remove_if_there(&self.socket)?;
        let listener = UnixListener::bind(&self.socket)?;
        Ok(Some(Occupied { listener, socket: self.socket.clone(), _held: lock }))
    }
}

pub(super) struct Occupied {
    pub(super) listener: UnixListener,
    socket: PathBuf,
    _held: File,
}

impl Drop for Occupied {
    fn drop(&mut self) {
        #[expect(clippy::let_underscore_must_use, reason = "the next server removes what is left here before it listens")]
        let _ = remove_if_there(&self.socket);
    }
}

fn remove_if_there(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn changes_answers(name: &str) -> bool {
    name.starts_with(OWN_SETTINGS_PREFIX) || SETTINGS_FROM_THE_ENVIRONMENT.contains(&name.to_ascii_uppercase().as_str())
}

fn this_build() -> std::io::Result<Vec<Vec<u8>>> {
    let program = std::env::current_exe()?.canonicalize()?;
    let file = std::fs::metadata(&program)?;
    let built = file.modified()?.duration_since(UNIX_EPOCH).map_err(std::io::Error::other)?;
    Ok(vec![program.as_os_str().as_bytes().to_vec(), file.len().to_le_bytes().to_vec(), built.as_nanos().to_le_bytes().to_vec()])
}
