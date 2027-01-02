// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;
use std::time::Instant;

use quire_canvas::drawing::{self, Cx, Drawing};
use quire_canvas::ojson::Json;

use super::DrawingEditor;

impl DrawingEditor {
    pub(super) fn checkpoint(&mut self) {
        if let Some(d) = &self.d {
            self.hist.checkpoint(&d.state);
        }
        self.cx.tick();
    }

    pub(super) fn touch(&mut self) {
        self.dirty = true;
        self.last_edit = Instant::now();
    }

    pub(super) fn undo(&mut self) {
        if self.d.as_mut().is_some_and(|d| self.hist.undo(&mut d.state)) {
            self.after_history_step();
        }
    }

    pub(super) fn redo(&mut self) {
        if self.d.as_mut().is_some_and(|d| self.hist.redo(&mut d.state)) {
            self.after_history_step();
        }
    }

    fn after_history_step(&mut self) {
        if let Some(d) = &self.d {
            let live: HashSet<&str> = drawing::live(&d.state.elements).filter_map(|e| e.str("id")).collect();
            self.sel.retain(|s| live.contains(s.as_str()));
            self.typing = None;
            self.touch();
        }
    }

    pub(super) fn on_sel(&mut self, f: impl FnOnce(&mut Drawing, &[String], &mut Cx)) {
        if self.sel.is_empty() || self.d.is_none() {
            return;
        }
        self.checkpoint();
        let sel = self.unlocked_sel();
        if let Some(d) = &mut self.d {
            f(d, &sel, &mut self.cx);
        }
        self.touch();
    }

    pub(super) fn unlocked_sel(&self) -> Vec<String> {
        let Some(d) = &self.d else { return Vec::new() };
        self.sel.iter().filter(|id| d.get(id).is_some_and(|e| e.bool("locked") != Some(true))).cloned().collect()
    }

    pub(super) fn set_style(&mut self, key: &str, v: &Json) {
        match (key, v) {
            ("strokeColor", Json::Str(s)) => self.style.stroke.clone_from(s),
            ("backgroundColor", Json::Str(s)) => self.style.background.clone_from(s),
            ("fillStyle", Json::Str(s)) => self.style.fill_style.clone_from(s),
            ("strokeStyle", Json::Str(s)) => self.style.stroke_style.clone_from(s),
            ("textAlign", Json::Str(s)) => self.style.text_align.clone_from(s),
            ("strokeWidth", _) => self.style.stroke_width = v.as_f64().unwrap_or(2.0),
            ("roughness", _) => self.style.roughness = v.as_f64().unwrap_or(1.0),
            ("opacity", _) => self.style.opacity = v.as_f64().unwrap_or(100.0),
            ("fontSize", _) => self.style.font_size = v.as_f64().unwrap_or(20.0),
            ("fontFamily", _) => self.style.font_family = v.as_f64().unwrap_or(5.0) as i64,
            ("startArrowhead", _) => self.style.start_arrow = v.as_str().map(str::to_string),
            ("endArrowhead", _) => self.style.end_arrow = v.as_str().map(str::to_string),
            _ => {}
        }
        if self.sel.is_empty() {
            return;
        }
        let text_key = matches!(key, "fontSize" | "fontFamily" | "textAlign" | "strokeColor" | "opacity");
        let sel = self.unlocked_sel();
        let Some(d) = &self.d else { return };
        let mut ids: Vec<String> = sel
            .iter()
            .filter(|id| {
                let k = d.get(id).and_then(|e| e.str("type")).unwrap_or_default();
                match key {
                    "fontSize" | "fontFamily" | "textAlign" => k == "text",
                    "startArrowhead" | "endArrowhead" => k == "arrow",
                    _ => true,
                }
            })
            .cloned()
            .collect();
        if text_key {
            ids.extend(
                drawing::live(&d.state.elements)
                    .filter(|e| e.str("containerId").is_some_and(|c| sel.iter().any(|s| s == c)))
                    .filter_map(|e| e.str("id").map(str::to_string)),
            );
        }
        if ids.is_empty() {
            return;
        }
        self.checkpoint();
        let mut measured: Vec<(String, String)> = Vec::new();
        if let Some(d) = &mut self.d {
            d.set_field(&ids, key, v, &mut self.cx);
            if matches!(key, "fontSize" | "fontFamily") {
                measured = ids
                    .iter()
                    .filter_map(|id| {
                        let e = d.get(id)?;
                        (e.str("type") == Some("text"))
                            .then(|| (id.clone(), e.str("rawText").or_else(|| e.str("originalText")).unwrap_or_default().to_string()))
                    })
                    .collect();
            }
        }
        for (id, raw) in measured {
            self.commit_text_size(&id, &raw);
        }
        self.touch();
    }

    pub(super) fn select_all(&mut self) {
        if let Some(d) = &self.d {
            self.sel = drawing::live(&d.state.elements)
                .filter(|e| e.get("containerId").is_none_or(Json::is_null))
                .filter_map(|e| e.str("id").map(str::to_string))
                .collect();
        }
    }

    pub(super) fn delete_sel(&mut self) {
        let gone = self.unlocked_sel();
        if gone.is_empty() {
            return;
        }
        self.on_sel(Drawing::erase);
        self.sel.retain(|s| !gone.contains(s));
    }

    pub(super) fn duplicate(&mut self) {
        let sel = self.sel.clone();
        if sel.is_empty() {
            return;
        }
        self.checkpoint();
        if let Some(d) = &mut self.d {
            self.sel = d.duplicate(&sel, 10.0, 10.0, &mut self.cx);
        }
        self.touch();
    }

    pub(super) fn copy(&self) -> Option<String> {
        let d = self.d.as_ref()?;
        let mut ids = self.sel.clone();
        ids.extend(
            drawing::live(&d.state.elements)
                .filter(|e| e.str("containerId").is_some_and(|c| self.sel.iter().any(|s| s == c)))
                .filter_map(|e| e.str("id").map(str::to_string)),
        );
        let els: Vec<drawing::El> =
            d.state.elements.iter().filter(|e| e.str("id").is_some_and(|i| ids.iter().any(|s| s == i))).cloned().collect();
        (!els.is_empty()).then(|| drawing::clipboard_json(&els, &d.state.files))
    }

    pub(super) fn paste(&mut self, text: &str, at: (f64, f64)) {
        if self.d.is_none() {
            return;
        }
        if let Some((els, files)) = drawing::from_clipboard(text) {
            self.checkpoint();
            if let Some(d) = &mut self.d {
                match d.paste(els, &files, at, &mut self.cx) {
                    Ok(ids) => self.sel = ids,
                    Err(e) => {
                        self.hist.cancel(&mut d.state);
                        self.notice = Some(format!("Not pasted: {e}"));
                        return;
                    }
                }
            }
            self.touch();
            return;
        }
        let t = text.trim_end();
        if t.is_empty() {
            return;
        }
        self.checkpoint();
        let Some(d) = &mut self.d else { return };
        let e = d.new_element("text", at.0, at.1, &self.style, &mut self.cx);
        let id = d.add(e, &mut self.cx);
        self.commit_text_size(&id, t);
        self.sel = vec![id];
        self.touch();
    }

    pub(super) fn toggle_lock(&mut self) {
        let Some(d) = &self.d else { return };
        let locked = self.sel.iter().filter_map(|id| d.get(id)).all(|e| e.bool("locked") == Some(true));
        let sel = self.sel.clone();
        if sel.is_empty() {
            return;
        }
        self.checkpoint();
        if let Some(d) = &mut self.d {
            d.lock(&sel, !locked, &mut self.cx);
        }
        self.touch();
    }
}
