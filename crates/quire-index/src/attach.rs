// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_vault::NotePath;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachmentKind {
    Pdf,
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextSource {
    Embedded,
    Ocr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentText {
    pub path: NotePath,
    pub kind: AttachmentKind,
    pub pages: Vec<String>,
    pub source_hash: String,
    pub by: TextSource,
}
