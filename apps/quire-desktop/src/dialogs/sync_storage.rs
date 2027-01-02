// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::{RichText, Ui};
use quire_app::Workspace;

use super::sync_settings::{SyncForm, SyncVia};
use crate::design::access::Access;
use crate::design::tokens::font;
use crate::theme::Palette;

const S3_PRESETS: &[(&str, &str, &str)] = &[
    ("AWS", "https://s3.us-east-1.amazonaws.com", "us-east-1"),
    ("Cloudflare R2", "https://ACCOUNT_ID.r2.cloudflarestorage.com", "auto"),
    ("Backblaze B2", "https://s3.us-west-004.backblazeb2.com", "us-west-004"),
    ("Wasabi", "https://s3.us-east-1.wasabisys.com", "us-east-1"),
    ("MinIO", "http://127.0.0.1:9000", "us-east-1"),
];

pub(super) fn sync_target(f: &SyncForm) -> quire_app::vault_sync::SyncTarget {
    use quire_app::vault_sync::{RemoteProfile, SyncTarget, s3_virtual_hosted_default};
    match f.via {
        SyncVia::Folder => SyncTarget::Folder(std::path::PathBuf::from(f.folder.trim())),
        SyncVia::Server => SyncTarget::Server { url: f.server.trim().to_string(), token: f.token.trim().to_string() },
        SyncVia::S3 => SyncTarget::Remote {
            profile: RemoteProfile::S3 {
                endpoint: f.s3_endpoint.trim().to_string(),
                region: f.s3_region.trim().to_string(),
                bucket: f.s3_bucket.trim().to_string(),
                prefix: f.s3_prefix.trim().to_string(),
                virtual_hosted: s3_virtual_hosted_default(f.s3_endpoint.trim(), f.s3_bucket.trim()),
                allow_http: f.allow_http,
            },
            secret: f.remote_secret(true),
        },
        SyncVia::WebDav => SyncTarget::Remote {
            profile: RemoteProfile::Webdav { url: f.dav_url.trim().to_string(), allow_http: f.allow_http },
            secret: f.remote_secret(false),
        },
    }
}

pub(super) fn remote_ready(f: &SyncForm) -> bool {
    match f.via {
        SyncVia::S3 => [&f.s3_endpoint, &f.s3_region, &f.s3_bucket, &f.s3_access_key, &f.s3_secret].iter().all(|s| !s.trim().is_empty()),
        SyncVia::WebDav => [&f.dav_url, &f.dav_user].iter().all(|s| !s.trim().is_empty()) && !f.dav_password.is_empty(),
        _ => false,
    }
}

pub(super) fn s3_fields(ui: &mut Ui, f: &mut SyncForm, pal: &Palette) {
    ui.label("Provider");
    ui.horizontal_wrapped(|ui| {
        for (name, endpoint, region) in S3_PRESETS {
            if ui.small_button(*name).on_hover_text(*endpoint).clicked() {
                f.s3_endpoint = (*endpoint).to_string();
                f.s3_region = (*region).to_string();
                f.allow_http = endpoint.starts_with("http://");
                f.test_result = None;
            }
        }
    });
    ui.end_row();
    ui.label("Endpoint");
    ui.vertical(|ui| {
        ui.add(egui::TextEdit::singleline(&mut f.s3_endpoint).hint_text("https://s3.us-east-1.amazonaws.com").desired_width(320.0))
            .named("Endpoint");
        if f.s3_endpoint.contains("ACCOUNT_ID") {
            ui.label(RichText::new("Put your Cloudflare account ID in the address.").size(font::SMALL).color(pal.muted));
        }
    });
    ui.end_row();
    ui.label("Region");
    ui.add(egui::TextEdit::singleline(&mut f.s3_region).hint_text("us-east-1 (R2: auto)").desired_width(320.0)).named("Region");
    ui.end_row();
    ui.label("Bucket");
    ui.add(egui::TextEdit::singleline(&mut f.s3_bucket).hint_text("my-notes").desired_width(320.0)).named("Bucket");
    ui.end_row();
    ui.label("Folder in bucket");
    ui.add(egui::TextEdit::singleline(&mut f.s3_prefix).hint_text("optional").desired_width(320.0)).named("Folder in the bucket");
    ui.end_row();
    s3_secret_fields(ui, f);
}

fn s3_secret_fields(ui: &mut Ui, f: &mut SyncForm) {
    ui.label("Access key ID");
    ui.add(egui::TextEdit::singleline(&mut f.s3_access_key).desired_width(320.0)).named("Access key ID");
    ui.end_row();
    ui.label("Secret access key");
    ui.add(egui::TextEdit::singleline(&mut f.s3_secret).password(true).desired_width(320.0)).named("Secret access key");
    ui.end_row();
}

pub(super) fn dav_fields(ui: &mut Ui, f: &mut SyncForm) {
    ui.label("WebDAV folder");
    ui.add(
        egui::TextEdit::singleline(&mut f.dav_url)
            .hint_text("https://cloud.example.com/remote.php/dav/files/me/Quire")
            .desired_width(320.0),
    )
    .named("WebDAV folder");
    ui.end_row();
    dav_secret_fields(ui, f);
}

fn dav_secret_fields(ui: &mut Ui, f: &mut SyncForm) {
    ui.label("User name");
    ui.add(egui::TextEdit::singleline(&mut f.dav_user).desired_width(320.0)).named("User name");
    ui.end_row();
    ui.label("Password");
    ui.add(egui::TextEdit::singleline(&mut f.dav_password).password(true).hint_text("an app password").desired_width(320.0))
        .named("Password");
    ui.end_row();
}

pub(super) fn remote_configured(
    ui: &mut Ui,
    f: &mut SyncForm,
    ws: &mut Workspace,
    cfg: &quire_app::vault_sync::SyncConfig,
    profile: &quire_app::vault_sync::RemoteProfile,
    pal: &Palette,
) {
    use quire_app::vault_sync::{RemoteProfile, sync_target_of};
    let s3 = matches!(profile, RemoteProfile::S3 { .. });
    f.poll_test(ui);
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(f.test.is_none(), egui::Button::new("Test connection")).clicked() {
            match sync_target_of(cfg) {
                Ok(t) => f.start_test(t),
                Err(e) => f.test_result = Some(Err(e)),
            }
        }
        let label = if f.edit_credentials { "Cancel" } else { "Update credentials…" };
        if ui.button(label).clicked() {
            f.edit_credentials = !f.edit_credentials;
            f.clear_secrets();
        }
    });
    if f.edit_credentials {
        egui::Grid::new("sync-credentials").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            if s3 {
                s3_secret_fields(ui, f);
            } else {
                dav_secret_fields(ui, f);
            }
        });
        let ready = if s3 {
            !f.s3_access_key.trim().is_empty() && !f.s3_secret.trim().is_empty()
        } else {
            !f.dav_user.trim().is_empty() && !f.dav_password.is_empty()
        };
        if ui.add_enabled(ready && f.saving_credentials.is_none(), egui::Button::new("Check and save")).clicked() {
            match ws.sync_set_remote_secret_in_background(f.remote_secret(s3)) {
                Ok(rx) => {
                    f.test_result = None;
                    f.saving_credentials = Some(rx);
                }
                Err(e) => f.test_result = Some(Err(e)),
            }
        }
    }
    if let Some(rx) = &f.saving_credentials {
        match rx.try_recv() {
            Ok(Ok(m)) => {
                f.test_result = Some(Ok(format!("{m} Saved; syncing again.")));
                f.edit_credentials = false;
                f.saving_credentials = None;
                f.clear_secrets();
                ws.start_sync();
            }
            Ok(Err(e)) => {
                f.test_result = Some(Err(e));
                f.saving_credentials = None;
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {
                ui.add(egui::Spinner::new().size(font::SMALL));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => f.saving_credentials = None,
        }
    }
    f.show_test(ui, pal);
}
