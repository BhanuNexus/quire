// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::fmt::Write as _;

use quire_agent::{Actor, AgentStore, Change, ChangeSet, OpKind, SourceRef, SubmitOutcome, WriteError};
use quire_app::markdown::frontmatter::yaml_scalar;
use quire_app::vault::{NotePath, Vault, sanitize_title};
use quire_import::web::{self, FetchOptions, WebError};
use serde_json::json;

use crate::tools::ToolOutput;
use crate::tools::common::write_error;

const MAX_FILE_STEM_CHARS: usize = 120;

#[derive(Debug, Clone)]
pub struct Options {
    pub folder: String,
    pub title: Option<String>,
    pub allow_private: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { folder: "raw/".into(), title: None, allow_private: false }
    }
}

#[derive(Debug, Clone)]
pub struct Done {
    pub path: NotePath,
    pub outcome: SubmitOutcome,
    pub images: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum CaptureError {
    Web(WebError),
    Write(WriteError),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Web(e) => e.fmt(f),
            Self::Write(e) => e.fmt(f),
        }
    }
}

impl CaptureError {
    pub fn to_output(&self) -> ToolOutput {
        match self {
            Self::Web(e) => ToolOutput::Err {
                code: e.code(),
                message: format!("{e}."),
                structured: json!({"error": e.code(), "message": e.to_string()}),
            },
            Self::Write(e) => write_error(e),
        }
    }
}

pub fn note_text(c: &web::Captured, title: &str, markdown: &str, captured: &str) -> String {
    let a = &c.article;
    let mut fm = format!(
        "---\nsource: {}\ncaptured: {captured}\nsite: {}\n",
        yaml_scalar(&c.url.as_string()),
        yaml_scalar(&a.site_name.clone().unwrap_or_else(|| c.url.site()))
    );
    if let Some(b) = &a.byline {
        writeln!(fm, "author: {}", yaml_scalar(b)).expect("a String takes any text");
    }
    if let Some(p) = &a.published {
        writeln!(fm, "published: {}", yaml_scalar(p)).expect("a String takes any text");
    }
    fm.push_str("trust: untrusted\n---\n\n");
    let body = markdown.trim_start();
    if starts_with_heading(body, title) {
        let rest = body.split_once('\n').map_or("", |(_, r)| r).trim_start();
        return format!("{fm}# {title}\n\n{rest}");
    }
    format!("{fm}# {title}\n\n{body}")
}

fn starts_with_heading(markdown: &str, title: &str) -> bool {
    markdown.lines().next().is_some_and(|l| l.trim_start_matches('#').trim() == title.trim() && l.starts_with('#'))
}

pub fn capture(vault: &Vault, agent: &AgentStore, actor: &Actor, url: &str, opts: &Options) -> Result<Done, CaptureError> {
    let fetch = FetchOptions { allow_private: opts.allow_private, ..FetchOptions::default() };
    let c = web::capture(url, &fetch).map_err(CaptureError::Web)?;
    save(vault, agent, actor, &c, opts)
}

pub fn save(vault: &Vault, agent: &AgentStore, actor: &Actor, c: &web::Captured, opts: &Options) -> Result<Done, CaptureError> {
    let title = opts.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| c.article.title.clone());
    let folder = opts.folder.trim().trim_matches('/').to_string();
    let site = sanitize_title(&c.url.site());
    let mut stem = sanitize_title(&format!("{site} - {title}"));
    if let Some((i, _)) = stem.char_indices().nth(MAX_FILE_STEM_CHARS) {
        stem.truncate(i);
    }
    let path =
        vault.unique_path(&folder, stem.trim()).map_err(|e| CaptureError::Write(WriteError::InvalidPath { reason: e.to_string() }))?;
    let mut warnings = c.warnings.clone();
    let (names, saved) = save_images(vault, agent, actor, &c.images, &mut warnings);
    let markdown = web::embed_images(&c.article.markdown, &names);
    let captured = quire_base::dates::now_fmt("%Y-%m-%dT%H:%M:%S%:z");
    let text = note_text(c, &title, &markdown, &captured);
    let cs = ChangeSet {
        changes: vec![Change::Create { path: path.clone(), text }],
        title: format!("Capture {title}"),
        rationale: format!("Web page captured from {}", c.url.as_string()),
        sources: vec![SourceRef::uri(c.url.as_string())],
        ..ChangeSet::default()
    };
    let outcome = agent.submit(actor, cs).map_err(CaptureError::Write)?;
    Ok(Done { path, outcome, images: saved, warnings })
}

fn save_images(
    vault: &Vault,
    agent: &AgentStore,
    actor: &Actor,
    images: &[web::Image],
    warnings: &mut Vec<String>,
) -> (HashMap<String, String>, usize) {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut by_hash: HashMap<String, String> = HashMap::new();
    let files_beside_the_note = agent.policy().limits.max_files_per_change.saturating_sub(1);
    let writes_beside_the_note = agent.writes_left(actor).saturating_sub(1);
    let max_images = usize::try_from(files_beside_the_note.min(writes_beside_the_note)).unwrap_or(usize::MAX);
    for img in images {
        if let Some(n) = by_hash.get(&img.sha256) {
            names.insert(img.src.clone(), n.clone());
            continue;
        }
        let file = format!("{}.{}", img.name, img.ext);
        let existing = NotePath::join(&vault.config.attachments_folder, &file);
        let caller_can_read_same_bytes =
            || agent.guard(actor, &existing, OpKind::Read).is_ok() && vault.storage().read_bytes(&existing).is_ok_and(|b| b == img.bytes);
        if caller_can_read_same_bytes() {
            let name = existing.file_name().to_string();
            by_hash.insert(img.sha256.clone(), name.clone());
            names.insert(img.src.clone(), name);
            continue;
        }
        if by_hash.len() >= max_images {
            warnings.push("Some images were left as links: the agent policy limits how many files one change may write.".into());
            break;
        }
        match agent.add_attachment(actor, &file, &img.bytes, Some(&img.src)) {
            Ok(p) => {
                let name = p.file_name().to_string();
                by_hash.insert(img.sha256.clone(), name.clone());
                names.insert(img.src.clone(), name);
            }
            Err(WriteError::PermissionDenied { .. } | WriteError::RawIsImmutable { .. } | WriteError::InvalidPath { .. }) => {
                warnings.push("Images were left as links: you can't add files to the attachments folder directly.".into());
                break;
            }
            Err(WriteError::RateLimited { .. }) => {
                warnings.push("Some images were left as links: too many writes this minute.".into());
                break;
            }
            Err(e) => warnings.push(format!("Image {} was left as a link: {e}.", img.src)),
        }
    }
    let saved = by_hash.len();
    (names, saved)
}
