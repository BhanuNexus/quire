use super::{Deserialize, Duration, Path, Serialize, SyncConfig, raise_min_reader, sync_dir};

pub(super) const HELD_DELETES: &str = "held-deletes.json";

pub const ALLOW_DELETES_FOR: Duration = Duration::from_mins(15);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldDeletes {
    pub at: i64,
    pub notes: Vec<HeldNote>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub settings: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldNote {
    pub file: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldId {
    pub count: usize,
    pub digest: String,
}

impl HeldDeletes {
    pub(super) fn new(notes: &[(quire_sync::FileId, String)], settings: bool) -> Self {
        let mut notes: Vec<HeldNote> = notes.iter().map(|(f, p)| HeldNote { file: f.0.clone(), path: p.clone() }).collect();
        notes.sort_by(|a, b| a.path.cmp(&b.path));
        Self { at: crate::history_ops::now_ms(), notes, settings, allowed_until: None }
    }

    pub(super) fn keep(self, root: &Path, before: Option<&Self>) -> Result<(), String> {
        if before.is_none_or(|h| h.notes != self.notes) { self.save(root) } else { Ok(()) }
    }

    pub fn id(&self) -> HeldId {
        let mut ids: Vec<&str> = self.notes.iter().map(|n| n.file.as_str()).collect();
        ids.sort_unstable();
        HeldId { count: ids.len(), digest: quire_vault::ContentHash::of(&ids.join("\n")).hex().to_string() }
    }

    pub fn load(root: &Path) -> Option<Self> {
        let b = std::fs::read(sync_dir(root).join(HELD_DELETES)).ok()?;
        serde_json::from_slice(&b).ok()
    }

    pub(super) fn save(&self, root: &Path) -> Result<(), String> {
        let b = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::atomic::write(&sync_dir(root).join(HELD_DELETES), &b, false).map_err(|e| e.to_string())
    }

    pub(super) fn allowed_now(&self) -> std::collections::BTreeSet<quire_sync::FileId> {
        if self.allowed_until.is_none_or(|u| u <= crate::history_ops::now_ms()) {
            return std::collections::BTreeSet::new();
        }
        self.notes.iter().map(|n| quire_sync::FileId(n.file.clone())).collect()
    }
}

pub fn sync_allow_deletes_at(root: &Path, seen: &HeldId) -> Result<usize, String> {
    let mut held = HeldDeletes::load(root).ok_or("Sync isn't holding back any deletes for this vault.")?;
    if held.id() != *seen {
        return Err(format!(
            "The deletes held back changed since they were shown: now {} instead of {}. Nothing was sent; look at the new list and choose again.",
            held.notes.len(),
            seen.count
        ));
    }
    held.allowed_until = Some(crate::history_ops::now_ms() + i64::try_from(ALLOW_DELETES_FOR.as_millis()).unwrap_or(i64::MAX));
    held.save(root)?;
    Ok(held.notes.len())
}

pub fn sync_share_at(root: &Path, on: bool) -> Result<(), String> {
    let mut cfg = SyncConfig::load(root).ok_or("Sync isn't set up for this vault. Run `quire-cli sync join` first.")?;
    if on && !cfg.shared_state {
        raise_min_reader(&cfg)?;
    }
    cfg.shared_state = on;
    cfg.save(root)
}

pub fn skipped_notice(path: &str, why: &str) -> String {
    if let Some(detail) = why.strip_prefix(super::UNREADABLE) {
        return format!(
            "“{path}” can't be read on this computer{detail}, so it doesn't sync until it can be read. Nothing of it is sent or deleted, and the rest keeps syncing."
        );
    }
    format!(
        "“{path}” from another device can't be stored on this computer: {why}. It stays on your other devices and the rest keeps syncing; rename it there to get it here."
    )
}
