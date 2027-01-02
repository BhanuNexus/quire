// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod host;
mod meeting;
mod relay;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::server::SessionMemory;

pub use host::host;
pub use meeting::MeetingPoint;
pub use relay::Relay;

#[derive(Debug, Serialize, Deserialize)]
struct SessionTerms {
    allow_write: bool,
    client_key: Option<String>,
    memory: SessionMemory,
}

const FOR_THE_RELAY: &str = "quire";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToRelay {
    Ready,
    Refused(String),
    Remember(SessionMemory),
}

impl ToRelay {
    pub(crate) fn message(&self) -> Value {
        json!({ FOR_THE_RELAY: self })
    }

    fn in_message(message: &Value) -> Option<Self> {
        serde_json::from_value(message.get(FOR_THE_RELAY)?.clone()).ok()
    }
}

#[cfg(test)]
mod tests;
