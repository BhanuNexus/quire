// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

pub const RISKY_KINDS: &[&str] = &["execute", "fetch", "delete"];
pub const ALWAYS_OK_KINDS: &[&str] = &["read", "search", "think"];

pub fn may_allow_always(kind: &str) -> bool {
    ALWAYS_OK_KINDS.contains(&kind)
}

pub fn denied_by_default(kind: &str) -> bool {
    RISKY_KINDS.contains(&kind) || !ALWAYS_OK_KINDS.contains(&kind) && kind != "edit"
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequest {
    pub title: String,
    pub kind: String,
    pub detail: String,
    pub characters_not_shown: usize,
    pub options: Vec<PermissionOption>,
}

impl PermissionRequest {
    pub fn offered(&self) -> Vec<&PermissionOption> {
        self.options
            .iter()
            .filter(|o| !o.kind.ends_with("_always") || may_allow_always(&self.kind) || o.kind.starts_with("reject"))
            .collect()
    }

    pub(super) fn offered_option(&self, id: &str) -> Option<&PermissionOption> {
        self.offered().into_iter().find(|o| o.id == id)
    }

    pub fn default_option(&self) -> Option<&PermissionOption> {
        let deny =
            self.options.iter().find(|o| o.kind == "reject_once").or_else(|| self.options.iter().find(|o| o.kind.starts_with("reject")));
        if denied_by_default(&self.kind) { deny } else { self.options.iter().find(|o| o.kind == "allow_once").or(deny) }
    }
}

pub type PermissionAnswer = Option<String>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risky_kinds_never_get_allow_always_and_start_on_deny() {
        assert!(RISKY_KINDS.iter().all(|k| !may_allow_always(k) && denied_by_default(k)));
        assert!(may_allow_always("read") && !denied_by_default("read"));
        let opts = vec![
            PermissionOption { id: "a1".into(), name: "Allow".into(), kind: "allow_once".into() },
            PermissionOption { id: "a2".into(), name: "Always".into(), kind: "allow_always".into() },
            PermissionOption { id: "r1".into(), name: "Reject".into(), kind: "reject_once".into() },
        ];
        let exec = PermissionRequest {
            title: "rm -rf".into(),
            kind: "execute".into(),
            detail: String::new(),
            characters_not_shown: 0,
            options: opts,
        };
        assert_eq!(exec.default_option().unwrap().id, "r1");
        assert!(exec.offered_option("a2").is_none(), "an answer Quire didn't offer is no answer");
        assert!(exec.offered_option("a1").is_some() && exec.offered_option("r1").is_some());
        let read = PermissionRequest { kind: "read".into(), ..exec };
        assert_eq!(read.default_option().unwrap().id, "a1");
        assert_eq!(read.offered().len(), 3);
    }
}
