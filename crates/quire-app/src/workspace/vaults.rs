// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;
use std::sync::Arc;

use quire_index::IndexService;
use quire_vault::{Vault, VaultWatcher};

use super::{NoticeLevel, Workspace};
use crate::document::DocId;

impl Workspace {
    fn vault_attached(&mut self, vault: Vault) {
        self.manifest = None;
        self.verify = crate::manifest_verify::VerifyState::default();
        let agent = quire_agent::AgentStore::open(&vault, self.device.clone(), Arc::new(quire_agent::SystemClock));
        self.jobs.set_context(Some(crate::jobs::JobCx {
            vault: vault.without_keys(),
            index: self.index.handle(),
            agent: agent.clone(),
            chat: None,
            user_active: self.jobs.user_active_flag(),
            cancel: quire_intel::chat::CancelFlag::new(),
        }));
        self.agent = Some(agent);
        self.features.decor_generation += 1;
        self.vault = Some(vault);
        crate::features::vault_opened(self);
    }

    pub fn vault(&self) -> Option<&Vault> {
        self.vault.as_ref()
    }

    pub fn vault_root(&self) -> Option<&Path> {
        self.vault_root.as_deref()
    }

    pub fn vault_name(&self) -> String {
        if self.single_file.is_some() {
            return "Single file".into();
        }
        self.vault_root.as_deref().and_then(Path::file_name).map_or_else(|| "Notes".into(), |n| n.to_string_lossy().into_owned())
    }

    pub fn index(&self) -> &IndexService {
        &self.index
    }

    pub fn shared_index(&self) -> Arc<IndexService> {
        Arc::clone(&self.index)
    }

    pub fn open_vault(&mut self, root: &Path) -> Result<(), String> {
        self.open_vault_deferred(root)?;
        self.start_deferred();
        Ok(())
    }

    pub fn open_single_file(&mut self, file: &Path) -> Result<DocId, String> {
        let (vault, note) = Vault::open_single_file(file).map_err(|e| e.to_string())?;
        crate::secure_state::refuse_while_converting(self)?;
        self.save_all();
        self.docs.retain(|d| d.path.is_none());
        self.active = if self.docs.is_empty() { None } else { Some(0) };
        self.vault_root = None;
        self.watcher = None;
        self.deferred_start = false;
        self.single_file = file.canonicalize().ok().or_else(|| Some(file.to_path_buf()));
        self.attach_vault(vault);
        self.open_note(&note).ok_or_else(|| format!("Couldn't open {}", file.display()))
    }

    pub fn single_file(&self) -> Option<&Path> {
        self.single_file.as_deref()
    }

    pub fn open_vault_deferred(&mut self, root: &Path) -> Result<(), String> {
        let vault = crate::secure_state::open_vault_now(root)?;
        crate::secure_state::refuse_while_converting(self)?;
        self.save_all();
        self.index.detach();
        self.docs.retain(|d| d.path.is_none());
        self.active = if self.docs.is_empty() { None } else { Some(0) };
        self.vault_root = Some(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
        self.single_file = None;
        self.watcher = None;
        self.deferred_start = true;
        self.vault_attached(vault);
        self.settings.last_vault = self.vault_root.clone();
        self.apply_embedder();
        self.apply_ai_switch();
        Ok(())
    }

    pub fn start_deferred(&mut self) {
        if !std::mem::take(&mut self.deferred_start) {
            return;
        }
        let (Some(vault), Some(root)) = (self.vault.clone(), self.vault_root.clone()) else { return };
        quire_ai::engine::prepare_spawner();
        crate::secure_state::start_pass(self);
        self.watcher = match VaultWatcher::start(&root) {
            Ok(w) => Some(w),
            Err(e) => {
                self.notify(NoticeLevel::Warn, format!("Not watching for outside changes: {e}"));
                None
            }
        };
        self.recheck_open_notes();
        let manifest = quire_vault::changes::Manifest::open(&vault);
        self.manifest = Some(manifest.clone());
        self.index.load_cached(vault, manifest);
        crate::manifest_verify::opened(self, &root);
        self.start_sync();
    }

    pub fn attach_vault(&mut self, vault: Vault) {
        self.index.load(vault.clone());
        self.vault_attached(vault);
    }

    pub fn manifest(&self) -> Option<&quire_vault::changes::Manifest> {
        self.manifest.as_ref()
    }

    pub fn reload_index(&self) {
        if let Some(v) = self.vault.clone() {
            match self.manifest.clone() {
                Some(m) => self.index.load_cached(v, m),
                None => self.index.load(v),
            }
        }
    }
}
