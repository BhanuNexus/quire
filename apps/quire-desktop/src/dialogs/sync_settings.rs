// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use crossbeam_channel::Receiver;
use egui::{RichText, Ui};
use quire_app::Workspace;
use quire_base::dates;

use super::about::SOURCE_URL;
use super::sync_devices::{DevicesPanel, sync_devices};
use super::sync_storage::{dav_fields, remote_configured, remote_ready, s3_fields, sync_target};
use crate::design::access::Access;
use crate::design::parts::{danger_button, disclosure};
use crate::design::tokens::{font, inset, radius, space};
use crate::theme::Palette;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum SyncMode {
    #[default]
    Create,
    Join,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum SyncVia {
    #[default]
    Folder,
    Server,
    S3,
    WebDav,
}

#[derive(Default)]
pub(super) struct SyncForm {
    pub(super) mode: SyncMode,
    pub(super) via: SyncVia,
    pub(super) folder: String,
    pub(super) suggested: Option<Vec<(String, std::path::PathBuf)>>,
    pub(super) server: String,
    pub(super) token: String,
    pub(super) device: String,
    pub(super) pass: String,
    pub(super) pass2: String,
    pub(super) secret: String,
    pub(super) spaces: Option<Result<Vec<quire_app::vault_sync::SyncVaultInfo>, String>>,
    pub(super) chosen: Option<usize>,
    pub(super) error: Option<String>,
    pub(super) recovery: Option<String>,
    pub(super) show_key: bool,
    pub(super) confirm_stop: bool,
    pub(super) shared_pending: Option<(bool, Receiver<Result<(), String>>)>,
    pub(super) s3_endpoint: String,
    pub(super) s3_region: String,
    pub(super) s3_bucket: String,
    pub(super) s3_prefix: String,
    pub(super) s3_access_key: String,
    pub(super) s3_secret: String,
    pub(super) dav_url: String,
    pub(super) dav_user: String,
    pub(super) dav_password: String,
    pub(super) allow_http: bool,
    pub(super) test: Option<Receiver<Result<String, String>>>,
    pub(super) test_result: Option<Result<String, String>>,
    pub(super) edit_credentials: bool,
    pub(super) saving_credentials: Option<Receiver<Result<String, String>>>,
    pub(super) devices: DevicesPanel,
    pub(super) show_held: bool,
    pub(super) held_error: Option<String>,
    #[cfg(test)]
    pub(super) held_sample: Option<quire_app::vault_sync::HeldDeletes>,
}

impl SyncForm {
    pub(super) fn remote_secret(&self, s3: bool) -> quire_app::vault_sync::RemoteSecret {
        use quire_app::vault_sync::RemoteSecret;
        if s3 {
            RemoteSecret::S3 {
                access_key: self.s3_access_key.trim().to_string(),
                secret_key: self.s3_secret.trim().to_string(),
                session_token: None,
            }
        } else {
            RemoteSecret::Webdav { user: self.dav_user.trim().to_string(), password: self.dav_password.clone() }
        }
    }

    pub(super) fn clear_secrets(&mut self) {
        self.s3_secret.clear();
        self.dav_password.clear();
        self.token.clear();
    }

    fn done_setting_up(&mut self) {
        self.clear_secrets();
        self.test_result = None;
    }

    pub(super) fn start_test(&mut self, target: quire_app::vault_sync::SyncTarget) {
        self.test_result = None;
        self.test = Some(Workspace::sync_test_in_background(target));
    }

    pub(super) fn poll_test(&mut self, ui: &Ui) {
        if let Some(rx) = &self.test {
            match rx.try_recv() {
                Ok(r) => {
                    self.test_result = Some(r);
                    self.test = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)),
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.test = None,
            }
        }
    }

    pub(super) fn show_test(&self, ui: &mut Ui, pal: &Palette) {
        if self.test.is_some() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(font::SMALL));
                ui.label(RichText::new("Testing…").size(font::SMALL).color(pal.muted));
            });
        }
        match &self.test_result {
            Some(Ok(m)) => {
                ui.add(egui::Label::new(RichText::new(m).size(font::SMALL).color(pal.accent)).wrap());
            }
            Some(Err(e)) => {
                ui.add(egui::Label::new(RichText::new(e).size(font::SMALL).color(pal.danger)).wrap());
            }
            None => {}
        }
    }
}

fn held_deletes(ui: &mut Ui, f: &mut SyncForm, ws: &mut Workspace, h: &quire_app::vault_sync::HeldDeletes, pal: &Palette) {
    let n = h.notes.len();
    let allowed = h.allowed_until.is_some_and(|u| u > quire_base::time::now_ms());
    let (what, place, back) = if h.settings {
        ("vault settings files", "this vault's .quire/shared folder", "the files are back")
    } else {
        ("notes", "this vault's folder", "the notes are back")
    };
    egui::Frame::NONE.fill(pal.bg).corner_radius(radius::CONTROL).inner_margin(inset::CARD).show(ui, |ui| {
        ui.label(RichText::new(format!("{n} {what} are gone from {place}")).strong().color(pal.danger));
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "Sending this would delete {n} {what} on your other devices, so sync sent nothing, not even your other changes. \
                     If you deleted them on purpose, send these deletes. If not, check that the vault's folder is all there \
                     (a drive or cloud folder that went missing); sync goes on by itself once {back}."
                ))
                .size(font::SMALL)
                .color(pal.muted),
            )
            .wrap(),
        );
        ui.horizontal_wrapped(|ui| {
            if allowed {
                ui.label(RichText::new("Sending at the next sync…").color(pal.accent));
            } else if ui.button(format!("Send these {n} deletes")).clicked() {
                f.held_error = ws.sync_allow_deletes(&h.id()).err();
            }
            let label = if f.show_held { "Hide the list" } else { "Show which" };
            if ui.button(label).clicked() {
                f.show_held = !f.show_held;
            }
        });
        if let Some(e) = &f.held_error {
            ui.add(egui::Label::new(RichText::new(e).size(font::SMALL).color(pal.danger)).wrap());
        }
        ui.label(
            RichText::new("Also possible from a terminal: quire-cli sync allow-deletes <vault folder>.")
                .size(font::CAPTION)
                .color(pal.muted),
        );
        if f.show_held {
            egui::ScrollArea::vertical().id_salt("held-deletes").max_height(160.0).show(ui, |ui| {
                for note in &h.notes {
                    ui.add(egui::Label::new(RichText::new(&note.path).size(font::SMALL)).wrap());
                }
            });
        }
    });
}

pub(super) fn sync_settings(ui: &mut Ui, f: &mut SyncForm, ws: &mut Workspace, pal: &Palette) {
    use quire_app::vault_sync::SyncStatus;
    if f.devices.sample {
        sync_devices(ui, &mut f.devices, ws, true, pal);
        return;
    }
    #[cfg(test)]
    if let Some(h) = f.held_sample.clone() {
        held_deletes(ui, f, ws, &h, pal);
        return;
    }
    if let Some(h) = ws.sync.held.clone() {
        held_deletes(ui, f, ws, &h, pal);
        ui.add_space(space::BASE);
    }
    if ws.vault_root().is_none() {
        ui.label(RichText::new("Open a notes folder first; sync works per folder.").color(pal.muted));
        return;
    }
    if let Some(rk) = f.recovery.clone() {
        ui.label(RichText::new("Sync is on. Save your recovery key").strong());
        ui.label(
            RichText::new(
                "If you forget the passphrase, this key is the only way to get your synced notes onto a new device. \
                 Nobody can reset it for you. Keep it in a password manager or on paper.",
            )
            .size(font::SMALL)
            .color(pal.muted),
        );
        ui.add_space(space::SNUG);
        egui::Frame::NONE.fill(pal.bg).corner_radius(radius::CONTROL).inner_margin(inset::CARD).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(&rk).monospace().size(font::BODY).color(pal.strong)).wrap());
        });
        ui.horizontal(|ui| {
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(rk.clone());
            }
            if ui.button("I've saved it").clicked() {
                f.recovery = None;
            }
        });
        return;
    }

    if let Some(cfg) = ws.sync.config.clone() {
        let (label, detail, color) = match &ws.sync.status {
            SyncStatus::Off => ("Off".to_string(), String::new(), pal.muted),
            SyncStatus::Syncing => ("Syncing…".to_string(), String::new(), pal.accent),
            SyncStatus::Synced(at) => ("Up to date".to_string(), format!("checked {}s ago", at.elapsed().as_secs()), pal.accent),
            SyncStatus::Offline(e) => ("Offline, will keep trying".to_string(), e.clone(), pal.warn),
            SyncStatus::Waiting(e) => ("Waiting for files".to_string(), e.clone(), pal.warn),
            SyncStatus::Error(e) => ("Needs attention".to_string(), e.clone(), pal.danger),
            SyncStatus::Elsewhere(e) => ("Synced by another Quire".to_string(), e.clone(), pal.muted),
        };
        egui::Grid::new("sync-status").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            ui.label("Status");
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).color(color).strong());
                if !detail.is_empty() {
                    ui.label(RichText::new(detail).size(font::SMALL).color(pal.muted));
                }
            });
            ui.end_row();
            if cfg.remote.is_some() {
                ui.label("Storage");
                ui.add(egui::Label::new(cfg.transport_label()).wrap());
            } else if let Some(dir) = &cfg.folder {
                ui.label("Sync folder");
                ui.add(egui::Label::new(dir.display().to_string()).wrap());
            } else {
                ui.label("Server");
                ui.label(&cfg.server);
            }
            ui.end_row();
            ui.label("This device");
            ui.label(&cfg.device_name);
            ui.end_row();
            ui.label("Vault id");
            ui.label(RichText::new(&cfg.space.0[..12.min(cfg.space.0.len())]).monospace());
            ui.end_row();
        });
        ui.add_space(space::SNUG);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Sync now").clicked() {
                ws.sync_nudge();
            }
            if ui.button(if f.show_key { "Hide recovery key" } else { "Show recovery key" }).clicked() {
                f.show_key = !f.show_key;
            }
            let stop = if f.confirm_stop { "Click again to stop syncing" } else { "Stop syncing on this device" };
            if ui.add(danger_button(stop, pal)).clicked() {
                if f.confirm_stop {
                    if let Err(e) = ws.stop_sync() {
                        f.error = Some(e);
                    }
                    f.confirm_stop = false;
                } else {
                    f.confirm_stop = true;
                }
            }
        });
        if f.show_key
            && let Some(k) = ws.sync_recovery_key()
        {
            ui.add(egui::Label::new(RichText::new(k).monospace()).wrap());
        }
        if let Some(profile) = cfg.remote.clone() {
            remote_configured(ui, f, ws, &cfg, &profile, pal);
        }
        ui.add_space(space::TIGHT);
        let mut shared = f.shared_pending.as_ref().map_or(cfg.shared_state, |(on, _)| *on);
        if let Some((on, rx)) = &f.shared_pending {
            match rx.try_recv() {
                Ok(r) => {
                    f.error = r.and_then(|()| ws.sync_set_shared_state(*on)).err();
                    f.shared_pending = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)),
                Err(crossbeam_channel::TryRecvError::Disconnected) => f.shared_pending = None,
            }
        }
        ui.horizontal_wrapped(|ui| {
            let r = ui
                .add_enabled(f.shared_pending.is_none(), egui::Checkbox::new(&mut shared, "Also sync vault settings and review history"))
                .on_hover_text("Agent permissions, suggestions and their history travel with the vault.");
            if r.changed() {
                match ws.sync_share_vault_settings_in_background(shared) {
                    Ok(rx) => {
                        f.error = None;
                        f.shared_pending = Some((shared, rx));
                    }
                    Err(e) => f.error = Some(e),
                }
            }
            if f.shared_pending.is_some() {
                ui.add(egui::Spinner::new().size(font::SMALL));
            }
        });
        ui.label(
            RichText::new(if cfg.remote.is_some() {
                "Settings travel with the notes, to every device of this vault."
            } else if cfg.folder.is_some() {
                "Devices still on Quire 0.8 keep syncing notes; settings reach devices on 0.9 or later."
            } else {
                "Every device needs Quire 0.9 or later."
            })
            .size(font::SMALL)
            .color(pal.muted),
        );
        ui.label(
            RichText::new(if cfg.remote.is_some() {
                "Stopping leaves your notes here as they are, and the storage copy for your other devices."
            } else if cfg.folder.is_some() {
                "Stopping leaves your notes here as they are, and the sync folder for your other devices."
            } else {
                "Stopping leaves your notes here as they are, and the server copy for your other devices."
            })
            .size(font::SMALL)
            .color(pal.muted),
        );
        if let Some(e) = &f.error {
            ui.label(RichText::new(e).color(pal.danger));
        }
        ui.add_space(space::BASE);
        egui::CollapsingHeader::new("Devices and sync format").icon(disclosure).id_salt("sync-devices").show(ui, |ui| {
            sync_devices(ui, &mut f.devices, ws, cfg.server.is_empty(), pal);
        });
        return;
    }

    ui.label(
        RichText::new(
            "Keep this notes folder the same on all your devices. Notes are encrypted on this device with your passphrase \
             before they go anywhere, so nothing in between can read them or their names.",
        )
        .size(font::SMALL)
        .color(pal.muted),
    );
    ui.add_space(space::TIGHT);
    ui.horizontal_wrapped(|ui| {
        let before = f.via;
        ui.selectable_value(&mut f.via, SyncVia::Folder, "A synced folder (free)");
        ui.selectable_value(&mut f.via, SyncVia::Server, "Quire Sync server");
        ui.selectable_value(&mut f.via, SyncVia::S3, "S3-compatible storage");
        ui.selectable_value(&mut f.via, SyncVia::WebDav, "WebDAV");
        if f.via != before {
            f.spaces = None;
            f.test_result = None;
        }
    });
    f.poll_test(ui);
    poll_setup(ui, f, ws);
    match f.via {
        SyncVia::Folder => {
            ui.label(
                RichText::new(
                    "Pick a folder that Dropbox, iCloud Drive, Google Drive, OneDrive or Syncthing keeps on all your devices. \
                     Quire keeps an encrypted “Quire Sync” folder inside it.",
                )
                .size(font::SMALL)
                .color(pal.muted),
            );
        }
        SyncVia::Server => {
            ui.hyperlink_to(RichText::new("Run your own server").size(font::SMALL), format!("{SOURCE_URL}/blob/main/docs/self-hosting.md"));
        }
        SyncVia::S3 | SyncVia::WebDav => {
            ui.label(
                RichText::new(if f.via == SyncVia::S3 {
                    "AWS S3, Cloudflare R2, Backblaze B2, Wasabi, MinIO or any S3-compatible bucket. The storage sees only \
                     encrypted files with random names. Use a key that can reach only this bucket."
                } else {
                    "Nextcloud, ownCloud, Fastmail, Synology, rclone or any WebDAV folder. The server sees only encrypted \
                     files with random names. Use an app password if the server has them."
                })
                .size(font::SMALL)
                .color(pal.muted),
            );
            ui.hyperlink_to(
                RichText::new("Setup, permissions and costs per provider").size(font::SMALL),
                format!("{SOURCE_URL}/blob/main/docs/sync-backends.md"),
            );
        }
    }
    ui.add_space(space::SNUG);
    if f.device.is_empty() {
        f.device = quire_app::vault_sync::default_device_name();
    }
    let suggested = f.suggested.get_or_insert_with(quire_app::vault_sync::suggested_sync_folders).clone();
    egui::Grid::new("sync-setup").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
        match f.via {
            SyncVia::Folder => {
                ui.label("Sync folder");
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::TextEdit::singleline(&mut f.folder).hint_text("Choose a synced folder").desired_width(250.0))
                            .changed()
                        {
                            f.spaces = None;
                        }
                        if ui.button("Choose…").clicked()
                            && let Some(p) = rfd::FileDialog::new().pick_folder()
                        {
                            f.folder = p.display().to_string();
                            f.spaces = None;
                        }
                    });
                    if !suggested.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("On this computer:").size(font::SMALL).color(pal.muted));
                            for (label, p) in &suggested {
                                if ui.small_button(label).on_hover_text(p.display().to_string()).clicked() {
                                    f.folder = p.display().to_string();
                                    f.spaces = None;
                                }
                            }
                        });
                    }
                });
                ui.end_row();
            }
            SyncVia::Server => {
                ui.label("Server");
                ui.add(egui::TextEdit::singleline(&mut f.server).hint_text("https://sync.example.com").desired_width(320.0))
                    .named("Sync server");
                ui.end_row();
                ui.label("Server token");
                ui.add(egui::TextEdit::singleline(&mut f.token).password(true).desired_width(320.0)).named("Server token");
                ui.end_row();
            }
            SyncVia::S3 => s3_fields(ui, f, pal),
            SyncVia::WebDav => dav_fields(ui, f),
        }
        if matches!(f.via, SyncVia::S3 | SyncVia::WebDav) {
            ui.label("");
            ui.vertical(|ui| {
                ui.checkbox(&mut f.allow_http, "Allow http:// (a server on your own network only)");
                if ui.add_enabled(f.test.is_none() && remote_ready(f), egui::Button::new("Test connection")).clicked() {
                    let t = sync_target(f);
                    f.start_test(t);
                }
                f.show_test(ui, pal);
            });
            ui.end_row();
        }
        ui.label("This device");
        ui.add(egui::TextEdit::singleline(&mut f.device).desired_width(320.0)).named("This device");
        ui.end_row();
        ui.label("");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut f.mode, SyncMode::Create, "Start a new sync vault");
            ui.selectable_value(&mut f.mode, SyncMode::Join, "Join from another device");
        });
        ui.end_row();
        match f.mode {
            SyncMode::Create => {
                ui.label("Passphrase");
                ui.add(egui::TextEdit::singleline(&mut f.pass).password(true).desired_width(320.0)).named("Passphrase");
                ui.end_row();
                ui.label("Again");
                ui.add(egui::TextEdit::singleline(&mut f.pass2).password(true).desired_width(320.0)).named("Passphrase again");
                ui.end_row();
            }
            SyncMode::Join => {
                ui.label("Vault");
                ui.vertical(|ui| {
                    let find = match f.via {
                        SyncVia::Folder => "Find vaults in the folder",
                        SyncVia::Server => "Find vaults on the server",
                        SyncVia::S3 | SyncVia::WebDav => "Find vaults in the storage",
                    };
                    if ui.add_enabled(ws.sync_setup_running().is_none(), egui::Button::new(find)).clicked() {
                        f.spaces = None;
                        f.error = ws.sync_list_in_background(sync_target(f)).err();
                    }
                    if ws.sync_setup_running() == Some(quire_app::vault_sync::SetupKind::List) {
                        ui.add(egui::Spinner::new().size(font::SMALL));
                    }
                    match &f.spaces {
                        Some(Ok(list)) if list.is_empty() => {
                            let none = match f.via {
                                SyncVia::Folder => {
                                    "No Quire vaults in this folder yet. Start one from another device, and let the folder finish syncing."
                                }
                                SyncVia::Server => "No vaults on this server yet. Start one from another device.",
                                SyncVia::S3 | SyncVia::WebDav => "No Quire vaults in this storage yet. Start one from another device.",
                            };
                            ui.label(RichText::new(none).color(pal.muted));
                        }
                        Some(Ok(list)) => {
                            for (i, s) in list.iter().enumerate() {
                                let when = s.created.checked_mul(1000).and_then(|ms| dates::fmt_utc_ms(ms, "%Y-%m-%d")).unwrap_or_default();
                                let text = format!("Started {when} · {} · {}", s.detail, &s.space.0[..8.min(s.space.0.len())]);
                                ui.radio_value(&mut f.chosen, Some(i), text);
                            }
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new(e).color(pal.danger));
                        }
                        None => {}
                    }
                });
                ui.end_row();
                ui.label("Passphrase");
                ui.add(egui::TextEdit::singleline(&mut f.secret).password(true).hint_text("or recovery key").desired_width(320.0))
                    .named("Passphrase or recovery key");
                ui.end_row();
            }
        }
    });
    ui.add_space(space::SNUG);
    let reachable = match f.via {
        SyncVia::Folder => !f.folder.trim().is_empty(),
        SyncVia::Server => !f.server.trim().is_empty() && !f.token.trim().is_empty(),
        SyncVia::S3 | SyncVia::WebDav => remote_ready(f),
    };
    let ready = reachable && !f.device.trim().is_empty();
    match f.mode {
        SyncMode::Create => {
            let busy = ws.sync_setup_running().is_some();
            if ui.add_enabled(ready && !f.pass.is_empty() && !busy, egui::Button::new("Start syncing")).clicked() {
                f.error = None;
                if f.pass == f.pass2 {
                    match ws.sync_create_in_background(sync_target(f), f.pass.clone(), f.device.clone()) {
                        Ok(()) => {}
                        Err(e) => f.error = Some(e),
                    }
                } else {
                    f.error = Some("The passphrases don't match".into());
                }
            }
            if ws.sync_setup_running() == Some(quire_app::vault_sync::SetupKind::Create) {
                ui.add(egui::Spinner::new().size(font::SMALL));
            }
            ui.label(
                RichText::new("You'll type the passphrase once on each new device. It never leaves your devices.")
                    .size(font::SMALL)
                    .color(pal.muted),
            );
        }
        SyncMode::Join => {
            let chosen = f.chosen.and_then(|i| f.spaces.as_ref()?.as_ref().ok()?.get(i).cloned());
            let busy = ws.sync_setup_running().is_some();
            if ui.add_enabled(ready && chosen.is_some() && !f.secret.is_empty() && !busy, egui::Button::new("Join and sync")).clicked()
                && let Some(s) = chosen
            {
                f.error = None;
                match ws.sync_join_in_background(sync_target(f), s.space, f.secret.clone(), f.device.clone()) {
                    Ok(()) => {}
                    Err(e) => f.error = Some(e),
                }
            }
            if ws.sync_setup_running() == Some(quire_app::vault_sync::SetupKind::Join) {
                ui.add(egui::Spinner::new().size(font::SMALL));
            }
            ui.label(
                RichText::new("Notes already in this folder are kept and synced too. Same-named notes are kept side by side.")
                    .size(font::SMALL)
                    .color(pal.muted),
            );
        }
    }
    if let Some(e) = &f.error {
        ui.label(RichText::new(e).color(pal.danger));
    }
}

fn poll_setup(ui: &Ui, f: &mut SyncForm, ws: &mut Workspace) {
    use quire_app::vault_sync::SetupDone;
    for done in ws.take_sync_setup() {
        match done {
            SetupDone::Listed(list) => {
                f.chosen = list.as_ref().ok().filter(|l| l.len() == 1).map(|_| 0);
                f.spaces = Some(list);
            }
            SetupDone::Created(rk) => {
                f.recovery = Some(rk);
                f.pass.clear();
                f.pass2.clear();
                f.done_setting_up();
            }
            SetupDone::Joined => {
                f.secret.clear();
                f.done_setting_up();
            }
            SetupDone::Failed(_, e) => f.error = Some(e),
        }
    }
    if ws.sync_setup_running().is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
}
