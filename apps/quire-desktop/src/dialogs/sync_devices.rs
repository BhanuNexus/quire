// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use crossbeam_channel::Receiver;
use egui::{RichText, Ui};
use quire_app::Workspace;

use crate::design::access::Access;
use crate::design::tokens::{font, inset, radius, space};
use crate::theme::Palette;

#[derive(Default)]
pub(super) struct DevicesPanel {
    loading: Option<Receiver<Result<quire_app::vault_sync::SyncDevices, String>>>,
    list: Option<Result<quire_app::vault_sync::SyncDevices, String>>,
    removing: Option<(String, String)>,
    pass: String,
    pass2: String,
    removed: Option<Result<quire_app::vault_sync::DeviceRemoved, String>>,
    pub(super) sample: bool,
}

impl DevicesPanel {
    #[cfg(test)]
    pub(super) fn sample(step: usize) -> Self {
        use quire_app::vault_sync::{SyncDevice, SyncDevices};
        let dev = |id: &str, label: &str, quire: Option<&str>, this: bool, removed: bool| SyncDevice {
            id: id.repeat(32 / id.len()),
            label: label.into(),
            quire: quire.map(str::to_string),
            this,
            removed,
            has_key: quire.is_some(),
        };
        let devices = vec![
            dev("1a2b", "Asha's laptop (1a2b1a2b)", Some("0.13.0"), true, false),
            dev("9f8e", "The very long name of the old family desktop in the study (9f8e9f8e)", None, false, false),
            dev("c0de", "Phone (c0dec0de)", Some("0.13.0"), false, false),
            dev("dead", "Lost laptop (deaddead)", Some("0.13.0"), false, true),
        ];
        let mut p = Self { sample: true, list: Some(Ok(SyncDevices { devices, key_epoch: 1 })), ..Default::default() };
        if step == 1 {
            p.removing = Some(("c0de".repeat(8), "Phone (c0dec0de)".into()));
        }
        p
    }
}

fn poll_rx<T>(ui: &Ui, rx: &mut Option<Receiver<T>>) -> Option<T> {
    let r = rx.as_ref()?.try_recv();
    match r {
        Ok(v) => {
            *rx = None;
            Some(v)
        }
        Err(crossbeam_channel::TryRecvError::Empty) => {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            None
        }
        Err(crossbeam_channel::TryRecvError::Disconnected) => {
            *rx = None;
            None
        }
    }
}

pub(super) fn sync_devices(ui: &mut Ui, p: &mut DevicesPanel, ws: &Workspace, compacts_here: bool, pal: &Palette) {
    if p.list.is_none() && p.loading.is_none() && !p.sample {
        match ws.sync_devices_in_background() {
            Ok(rx) => p.loading = Some(rx),
            Err(e) => p.list = Some(Err(e)),
        }
    }
    if let Some(r) = poll_rx(ui, &mut p.loading) {
        p.list = Some(r);
    }
    let removing_now = !p.sample && ws.sync_removal_running();
    if removing_now {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
    if let Some(r) = ws.take_sync_removal() {
        p.removed = Some(r);
        p.removing = None;
        p.list = None;
    }
    let small = |t: &str| RichText::new(t.to_string()).size(font::SMALL).color(pal.muted);
    match &p.list {
        None => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(font::SMALL));
                ui.label(small("Looking up the vault's devices…"));
            });
        }
        Some(Err(e)) => {
            ui.add(egui::Label::new(RichText::new(e).color(pal.danger)).wrap());
        }
        Some(Ok(list)) => {
            let mut clicked = None;
            for d in &list.devices {
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 160.0).max(160.0);
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        ui.add(egui::Label::new(RichText::new(&d.label).strong()).wrap());
                        let mut notes = Vec::new();
                        if d.this {
                            notes.push("this device".to_string());
                        }
                        if d.removed {
                            notes.push("removed".into());
                        }
                        notes.push(d.quire.as_ref().map_or_else(|| "not synced yet".into(), |v| format!("Quire {v}")));
                        ui.add(egui::Label::new(small(&notes.join(" · "))).wrap());
                    });
                    if !d.this && !d.removed {
                        let b = ui.add_enabled(!removing_now, egui::Button::new(RichText::new("Remove this device").color(pal.danger)));
                        if b.clicked() {
                            clicked = Some((d.id.clone(), d.label.clone()));
                        }
                    }
                });
                ui.add_space(space::TIGHT);
            }
            if let Some(c) = clicked {
                p.removing = Some(c);
                p.removed = None;
                p.pass.clear();
                p.pass2.clear();
            }
        }
    }
    if let Some((id, label)) = p.removing.clone() {
        ui.add_space(space::SNUG);
        egui::Frame::NONE.fill(pal.bg).corner_radius(radius::CONTROL).inner_margin(inset::CARD).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(format!("Remove “{label}”?")).strong()).wrap());
            ui.add(
                egui::Label::new(small(
                    "The other devices get a new vault key at their next sync. The removed device keeps the notes it has, \
                     but can't read anything written from now on, and what it writes to sync is ignored \
                     (with access to the sync storage it can still delete or damage files there: change that access too). \
                     Devices that join later use the passphrase below: choose a new one if whoever has that device knows the current one.",
                ))
                .wrap(),
            );
            ui.add(
                egui::TextEdit::singleline(&mut p.pass).password(true).hint_text("Passphrase (8 characters or more)").desired_width(280.0),
            )
            .named("New passphrase");
            ui.add(egui::TextEdit::singleline(&mut p.pass2).password(true).hint_text("Again").desired_width(280.0))
                .named("New passphrase again");
            let ok = p.pass.chars().count() >= 8 && p.pass == p.pass2;
            ui.horizontal(|ui| {
                if ui.add_enabled(ok && !removing_now, egui::Button::new(RichText::new("Remove").color(pal.danger))).clicked() {
                    if let Err(e) = ws.sync_remove_device_in_background(id.clone(), std::mem::take(&mut p.pass)) {
                        p.removed = Some(Err(e));
                    }
                    p.pass2.clear();
                }
                if ui.button("Cancel").clicked() {
                    p.removing = None;
                    p.pass.clear();
                    p.pass2.clear();
                }
                if removing_now {
                    ui.add(egui::Spinner::new().size(font::SMALL));
                }
            });
        });
    }
    match &p.removed {
        Some(Ok(r)) => {
            ui.add_space(space::SNUG);
            ui.label(RichText::new("Removed. The vault's new recovery key:").strong());
            egui::Frame::NONE.fill(pal.bg).corner_radius(radius::CONTROL).inner_margin(inset::CARD).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(&r.recovery_key).monospace().color(pal.strong)).wrap());
            });
            ui.add(egui::Label::new(small("Save it: the old recovery key opens only what was written before.")).wrap());
            if !r.left_out.is_empty() {
                ui.add(egui::Label::new(small(&format!("Not given the new key (they must join again): {}", r.left_out.join(", ")))).wrap());
            }
            ui.add(egui::Label::new(small(&r.advice)).wrap());
            let mut done = false;
            ui.horizontal(|ui| {
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(r.recovery_key.clone());
                }
                done = ui.button("I've saved it").clicked();
            });
            if done {
                p.removed = None;
            }
        }
        Some(Err(e)) => {
            ui.add(egui::Label::new(RichText::new(e).color(pal.danger)).wrap());
        }
        None => {}
    }
    ui.add_space(space::BASE);
    ui.horizontal_wrapped(|ui| {
        if !compacts_here {
            ui.add(egui::Label::new(small("The sync server compacts its own history.")).wrap());
        } else if ui.button("Compact now").on_hover_text("Fold old revisions into a snapshot; the last 90 days of history stay.").clicked()
            && let Err(e) = ws.sync_compact()
        {
            p.list = Some(Err(e));
        }
    });
    if ui.small_button("Refresh").clicked() && !p.sample {
        p.list = None;
    }
}
