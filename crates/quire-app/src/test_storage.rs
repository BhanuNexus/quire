// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use quire_vault::{FileStat, NotePath, Result, Storage, Vault, VaultError};

pub(crate) struct Interfering {
    inner: Arc<dyn Storage>,
    save_before_next_write: Mutex<Option<(NotePath, String)>>,
    listing_fails: AtomicBool,
}

impl Interfering {
    pub(crate) fn vault(files: &[(&str, &str)]) -> (Arc<Self>, Vault) {
        let storage = Arc::new(Self {
            inner: Arc::clone(Vault::in_memory(files).storage()),
            save_before_next_write: Mutex::default(),
            listing_fails: AtomicBool::new(false),
        });
        let vault = Vault::new(Arc::<Self>::clone(&storage));
        (storage, vault)
    }

    pub(crate) fn another_program_saves_before_the_next_write(&self, path: &str, text: &str) {
        *self.save_before_next_write.lock().unwrap() = Some((NotePath::new(path), text.to_string()));
    }

    pub(crate) fn fail_listings(&self, fail: bool) {
        self.listing_fails.store(fail, Ordering::SeqCst);
    }

    fn let_the_other_program_save(&self, path: &NotePath) -> Result<()> {
        let waiting = self.save_before_next_write.lock().unwrap().take_if(|(p, _)| p == path);
        match waiting {
            Some((p, text)) => self.inner.write_bytes_atomic(&p, text.as_bytes()),
            None => Ok(()),
        }
    }

    fn check_listing(&self) -> Result<()> {
        if self.listing_fails.load(Ordering::SeqCst) { Err(VaultError::Watch("the drive went away".into())) } else { Ok(()) }
    }
}

impl Storage for Interfering {
    fn list(&self) -> Result<Vec<NotePath>> {
        self.check_listing()?;
        self.inner.list()
    }
    fn list_stat(&self) -> Result<Vec<(NotePath, Option<FileStat>)>> {
        self.check_listing()?;
        self.inner.list_stat()
    }
    fn read_bytes(&self, p: &NotePath) -> Result<Vec<u8>> {
        self.inner.read_bytes(p)
    }
    fn write_bytes_atomic(&self, p: &NotePath, b: &[u8]) -> Result<()> {
        self.let_the_other_program_save(p)?;
        self.inner.write_bytes_atomic(p, b)
    }
    fn write_bytes_if(&self, p: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, b: &[u8]) -> Result<bool> {
        self.let_the_other_program_save(p)?;
        self.inner.write_bytes_if(p, still, b)
    }
    fn rename(&self, a: &NotePath, b: &NotePath) -> Result<()> {
        self.inner.rename(a, b)
    }
    fn trash(&self, p: &NotePath) -> Result<()> {
        self.inner.trash(p)
    }
    fn exists(&self, p: &NotePath) -> bool {
        self.inner.exists(p)
    }
    fn modified(&self, p: &NotePath) -> Result<SystemTime> {
        self.inner.modified(p)
    }
    fn absolute(&self, p: &NotePath) -> Option<PathBuf> {
        self.inner.absolute(p)
    }
    fn list_under(&self, folder: &str) -> Result<Vec<NotePath>> {
        self.inner.list_under(folder)
    }
    fn remove(&self, p: &NotePath) -> Result<()> {
        self.inner.remove(p)
    }
}
