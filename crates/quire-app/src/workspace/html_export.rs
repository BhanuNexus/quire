// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_vault::NotePath;

use super::{NoticeLevel, Workspace};
use crate::document::Document;

impl Workspace {
    pub fn export_active_html(&mut self) -> Option<String> {
        if crate::secure_state::refuse_export(self) {
            return None;
        }
        let doc = self.active_doc()?;
        let title = doc.title();
        let text = crate::citations::render_source(self, &doc.text());
        let html = {
            let ix = self.index.read();
            let from = doc.path.clone();
            let vault = self.vault.as_ref();
            let body = quire_markdown::render::to_html(&text, &|l| {
                ix.resolve(&l.target, from.as_ref()).map(|p| {
                    if l.embed
                        && quire_canvas::excalidraw::is_drawing(p.as_str())
                        && let Some(svg) = vault.and_then(|v| crate::drawings::svg(v, &p, &|_| true))
                    {
                        return crate::drawings::data_url(&svg);
                    }
                    if l.embed { p.as_str().to_string() } else { format!("{}.html", quire_markdown::render::encode_url(p.stem())) }
                })
            });
            quire_markdown::render::html_document(&title, &crate::sanitize::note_html(&body))
        };
        let vault = self.vault.as_ref()?;
        let out = NotePath::new(format!("Exports/{title}.html"));
        match vault.write(&out, &html) {
            Ok(()) => {
                let shown = vault.storage().absolute(&out).map_or_else(|| out.to_string(), |p| p.display().to_string());
                self.notify(NoticeLevel::Info, format!("Exported to {shown}"));
                Some(shown)
            }
            Err(e) => {
                self.notify(NoticeLevel::Error, e.to_string());
                None
            }
        }
    }

    pub fn copy_as_html(&self, path: Option<&NotePath>) -> Option<crate::copy_html::CopiedHtml> {
        let doc = match path {
            Some(p) => self.docs.iter().find(|d| d.path.as_ref() == Some(p)),
            None => self.active_doc(),
        };
        let (src, selection) = match doc {
            Some(d) if path.is_none() && !d.selection().is_empty() => (d.buffer().slice(d.selection().range()), true),
            Some(d) => (d.text().to_string(), false),
            None => (self.vault.as_ref()?.read(path?).ok()?, false),
        };
        let note = path.cloned().or_else(|| doc.and_then(|d| d.path.clone()));
        let html = match &self.vault {
            Some(vault) => {
                let note = note.unwrap_or_else(|| NotePath::new(format!("{}.md", doc.map_or_default(Document::title))));
                crate::copy_html::render(vault, &self.index.read(), &self.features.citations.library, &note, &src)
            }
            None => crate::copy_html::render_without_vault(&crate::citations::render_source(self, &src)),
        };
        Some(crate::copy_html::CopiedHtml { html, text: crate::copy_html::plain_text(&src), selection })
    }
}
