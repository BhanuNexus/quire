// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_index::views;
use quire_vault::NotePath;

use crate::workspace::{NoticeLevel, Workspace};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardTarget {
    Block { note: NotePath, spec: String },
    Base { path: NotePath, view: usize },
    Agenda,
}

pub const AGENDA_BOARD_FILE: &str = "agenda-board.json";
const AGENDA_BOARD_FORMAT: u32 = 1;

pub const AGENDA_BOARD_SPEC: &str =
    "from: tasks\nlayout: kanban\ngroup: status\nfields: [text, priority, due, time_spent, time_estimate, contexts]\n";

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct AgendaBoardFile {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    view: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardSetting {
    Order { column: String, ids: Vec<String> },
    Lanes(Option<String>),
    Color { column: String, color: Option<String> },
}

impl Workspace {
    fn agenda_board_path(&self) -> Option<std::path::PathBuf> {
        if let Some(p) = &self.features.tasks.agenda_board_file {
            return Some(p.clone());
        }
        if cfg!(test) {
            return None;
        }
        Some(quire_agent::approval::default_state_dir(self.vault_root()?)?.join(AGENDA_BOARD_FILE))
    }

    pub fn agenda_board_spec(&self) -> String {
        let mut cached = self.features.tasks.agenda_board.borrow_mut();
        let extra = cached.get_or_insert_with(|| {
            let read = self.agenda_board_path().and_then(|p| std::fs::read_to_string(p).ok());
            read.and_then(|t| serde_json::from_str::<AgendaBoardFile>(&t).ok()).map_or_default(|f| f.view)
        });
        format!("{AGENDA_BOARD_SPEC}{extra}")
    }

    fn set_agenda_board(&mut self, key: &str, value: Option<&str>) {
        let spec = self.agenda_board_spec();
        let src = format!("```quire-view\n{spec}```\n");
        let Some(b) = views::find_blocks(&src).into_iter().next() else { return };
        let Some(out) = views::set_block_key(&src, &b, key, value) else { return };
        let body = out.strip_prefix("```quire-view\n").and_then(|o| o.strip_suffix("```\n")).unwrap_or_default();
        let extra = body.strip_prefix(AGENDA_BOARD_SPEC).unwrap_or(body).to_string();
        if let Some(p) = self.agenda_board_path() {
            let file = AgendaBoardFile { format: AGENDA_BOARD_FORMAT, view: extra.clone() };
            let saved = p.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
                let json = serde_json::to_string_pretty(&file).map_err(std::io::Error::other)?;
                quire_base::fs::write_atomic(&p, json.as_bytes(), quire_base::fs::Options::STATE)
            });
            if let Err(e) = saved {
                self.notify(NoticeLevel::Warn, format!("Couldn't keep the board's order: {e}"));
            }
        }
        *self.features.tasks.agenda_board.borrow_mut() = Some(extra);
        self.features.decor_generation += 1;
    }
}

fn agenda_setting_without_locked(
    ws: &mut Workspace,
    setting: &BoardSetting,
    key: String,
    value: Option<String>,
) -> Option<(String, Option<String>)> {
    let vault = ws.vault().cloned()?;
    let locked = |p: &str| vault.locked_folder(&NotePath::new(p)).is_some();
    let column = match setting {
        BoardSetting::Order { column, .. } | BoardSetting::Color { column, .. } => column,
        BoardSetting::Lanes(_) => return Some((key, value)),
    };
    if !column.is_empty() && !ws.task_prefs().statuses.iter().any(|s| s.eq_ignore_ascii_case(column)) {
        let spec = ws.agenda_board_spec();
        let from_plain_note =
            ws.run_view(&spec, None).as_ref().as_ref().is_ok_and(|r| r.rows.iter().any(|x| x.group == *column && !locked(x.path.as_str())));
        if !from_plain_note {
            ws.notify(NoticeLevel::Info, "A column made only by locked notes isn't remembered on this device");
            return None;
        }
    }
    match setting {
        BoardSetting::Order { ids, .. } => {
            let plain: Vec<String> = ids.iter().filter(|id| !locked(id)).cloned().collect();
            Some((key, (!plain.is_empty()).then(|| views::format_id_list(&plain))))
        }
        _ => Some((key, value)),
    }
}

pub(super) fn set_board(ws: &mut Workspace, target: &BoardTarget, setting: &BoardSetting) {
    let (key, value) = match setting {
        BoardSetting::Order { column, ids } => {
            (format!("order.{}", views::column_key(column)), (!ids.is_empty()).then(|| views::format_id_list(ids)))
        }
        BoardSetting::Lanes(l) => ("swimlanes".to_string(), l.clone()),
        BoardSetting::Color { column, color } => (format!("color.{}", views::column_key(column)), color.clone()),
    };
    if *target == BoardTarget::Agenda {
        let Some((key, value)) = agenda_setting_without_locked(ws, setting, key, value) else { return };
        ws.set_agenda_board(&key, value.as_deref());
        return;
    }
    match target {
        BoardTarget::Agenda => {}
        BoardTarget::Block { note, spec } => {
            let Some(src) = ws.current_text(note) else { return };
            let Some(b) = views::find_blocks(&src).into_iter().find(|b| b.spec == *spec) else {
                ws.notify(NoticeLevel::Warn, "The view changed; try again");
                return;
            };
            let Some(out) = views::set_block_key(&src, &b, &key, value.as_deref()) else { return };
            if out != src
                && let Err(e) = ws.write_note_with_history(note, &src, &out, crate::history_ops::now_ms())
            {
                ws.notify(NoticeLevel::Error, e);
            }
        }
        BoardTarget::Base { path, view } => {
            use quire_import::obsidian::base::{self as qb, YamlValue};
            let Some(vault) = ws.vault().cloned() else { return };
            let Ok(text) = vault.read(path) else { return };
            let Ok(base) = qb::parse(&text) else { return };
            let Some(spec) = base.views.get(*view).and_then(|v| views::parse(&v.spec).ok()) else { return };
            let out = match setting {
                BoardSetting::Order { column, ids } => {
                    let mut order = spec.order;
                    match order.iter_mut().find(|(c, _)| c.eq_ignore_ascii_case(column)) {
                        Some((_, v)) => v.clone_from(ids),
                        None => order.push((column.clone(), ids.clone())),
                    }
                    order.retain(|(_, v)| !v.is_empty());
                    let value = (!order.is_empty()).then(|| qb::card_order_yaml(&order));
                    qb::set_view_key(&text, *view, "cardOrder", value.as_ref())
                }
                BoardSetting::Lanes(l) => {
                    let value = l.as_ref().map(|l| YamlValue::Inline(quire_markdown::frontmatter::yaml_scalar(l)));
                    qb::set_view_key(&text, *view, "swimlaneBy", value.as_ref())
                }
                BoardSetting::Color { column, color } => {
                    let mut colors = spec.colors;
                    colors.retain(|(c, _)| !c.eq_ignore_ascii_case(column));
                    if let Some(c) = color {
                        colors.push((column.clone(), c.clone()));
                    }
                    let value = (!colors.is_empty()).then(|| qb::colors_yaml(&colors));
                    qb::set_view_key(&text, *view, "columnColors", value.as_ref())
                }
            };
            let Some(out) = out else {
                ws.notify(NoticeLevel::Warn, format!("{} keeps its views in a form Quire can't edit", path.stem()));
                return;
            };
            if out != text {
                let now = crate::history_ops::now_ms();
                if let Err(e) = vault.snapshot(path, &text, now - 1, true) {
                    let why = format!("Didn't change {}: its version from before couldn't be kept in history ({e})", path.stem());
                    ws.notify(NoticeLevel::Error, why);
                    return;
                }
                match vault.write_if(path, Some(&text), &out) {
                    Ok(true) => {
                        crate::history_ops::keep_or_tell(&vault, path, &out, now, None);
                        ws.features.decor_generation += 1;
                    }
                    Ok(false) => ws.notify(NoticeLevel::Warn, format!("{} changed just now; try again", path.stem())),
                    Err(e) => ws.notify(NoticeLevel::Error, format!("Couldn't save {}: {e}", path.stem())),
                }
            }
        }
    }
}
