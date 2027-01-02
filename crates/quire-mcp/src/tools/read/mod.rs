// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

use quire_agent::{LedgerQuery, Mode, Op, OpKind, ProposalFilter, ProposalStatus, ProposalSummary};
use quire_app::index::{SearchFilters, SearchKind, views};
use quire_app::intel::chat::{ChatRequest, chat_text};
use quire_app::intel::{extractive_answer, retrieve_in};
use quire_app::markdown::{Value as FmValue, frontmatter, outline};
use quire_app::vault::{ContentHash, NotePath};
use serde_json::{Value, json};

use super::common::{
    TIME_FORMATS, UNKNOWN_ACTOR, actor_of, existing, fence_untrusted, flag, int, int_any, iso, last_actor, list, list_any, modified,
    modified_ms, note_link, note_uri, opt, opt_any, parse_time, req, s, time_any, tool, trust, trust_of_read, unified, until_any,
    version_any, version_arg, visible,
};
use super::{Access, Annotations, CallExt, Tool, ToolCx, ToolOutput};
use crate::bounds::{self, Cursor, Start};
use crate::edit::{line_count, section_lines};
use crate::instructions;

mod ask;
mod diff;
mod false_claims;
mod history;
mod list;
mod neighbors;
mod outline_tool;
mod properties;
mod proposals;
mod query_view;
mod read_version;
mod recent_activity;
mod search;
mod shared;
mod tags;
mod tasks;
mod vault_info;
mod view;

pub use shared::own_pending;
pub(crate) use shared::stale as stale_cursor;
use shared::{more_line, stale, window};

pub fn tools_before_canvas() -> Vec<Box<dyn Tool>> {
    vec![
        vault_info::register(),
        search::register(),
        view::register(),
        outline_tool::register(),
        list::register(),
        neighbors::register(),
        recent_activity::register(),
        ask::register(),
        history::register(),
        read_version::register(),
        diff::register(),
        tags::register(),
        properties::register(),
        query_view::register(),
        tasks::register(),
        proposals::register(),
        false_claims::register(),
    ]
}
