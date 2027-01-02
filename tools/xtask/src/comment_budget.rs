// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::repository::LinesByArea;

const FILE: &str = "tools/xtask/comment-budget.toml";

const HOW_TO_FIX: &str = "Say it in code instead: a clearer name, a type, a named constant, a test named after the rule,
or a reason on #[expect]. A decision that none of these can hold goes in docs/design/.";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Budget {
    comment_lines_allowed: BTreeMap<String, usize>,
}

impl Budget {
    pub(crate) fn load(root: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(root.join(FILE)).map_err(|error| format!("cannot read {FILE}: {error}"))?;
        toml::from_str(&text).map_err(|error| format!("cannot parse {FILE}: {error}"))
    }

    pub(crate) fn check(&self, actual: &LinesByArea) -> Result<String, String> {
        let over: Vec<String> = actual
            .iter()
            .filter(|(area, lines)| **lines > self.allowed(area))
            .map(|(area, lines)| format!("  {area}: {lines} comment lines, {} allowed", self.allowed(area)))
            .collect();
        if !over.is_empty() {
            return Err(format!("error: new comments in\n{}\n{HOW_TO_FIX}", over.join("\n")));
        }
        let left: usize = actual.values().sum();
        let hint = if self.lowered_to(actual) == *self { "" } else { "; run `cargo xtask comments --lower` to keep the gain" };
        Ok(format!("ok: {left} comment lines left{hint}"))
    }

    pub(crate) fn lowered_to(&self, actual: &LinesByArea) -> Self {
        let comment_lines_allowed = self
            .comment_lines_allowed
            .iter()
            .map(|(area, allowed)| (area.clone(), actual.get(area).map_or(0, |lines| *lines.min(allowed))))
            .filter(|(_, allowed)| *allowed > 0)
            .collect();
        Self { comment_lines_allowed }
    }

    #[expect(clippy::disallowed_methods, reason = "a repository tool, never shipped: git keeps the old file")]
    pub(crate) fn save(&self, root: &Path) -> Result<String, String> {
        let text = toml::to_string(self).map_err(|error| format!("cannot write {FILE}: {error}"))?;
        std::fs::write(root.join(FILE), text).map_err(|error| format!("cannot write {FILE}: {error}"))?;
        Ok(format!("wrote {FILE}"))
    }

    fn allowed(&self, area: &str) -> usize {
        self.comment_lines_allowed.get(area).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(areas: &[(&str, usize)]) -> LinesByArea {
        areas.iter().map(|(area, lines)| ((*area).to_owned(), *lines)).collect()
    }

    fn budget(areas: &[(&str, usize)]) -> Budget {
        Budget { comment_lines_allowed: lines(areas) }
    }

    #[test]
    fn the_budget_itself_passes() {
        assert_eq!(budget(&[("a", 2)]).check(&lines(&[("a", 2)])), Ok("ok: 2 comment lines left".to_owned()));
    }

    #[test]
    fn one_line_over_fails_and_names_the_area() {
        let error = budget(&[("a", 2), ("b", 5)]).check(&lines(&[("a", 3), ("b", 1)])).unwrap_err();
        assert!(error.contains("a: 3 comment lines, 2 allowed"), "{error}");
        assert!(!error.contains("b:"), "{error}");
    }

    #[test]
    fn an_area_without_a_budget_may_have_no_comments() {
        assert!(budget(&[]).check(&lines(&[("new", 1)])).is_err());
        assert!(budget(&[]).check(&lines(&[("new", 0)])).is_ok());
    }

    #[test]
    fn lowering_never_raises_and_drops_finished_areas() {
        let lowered =
            budget(&[("fewer", 9), ("more", 2), ("done", 4), ("gone", 1)]).lowered_to(&lines(&[("fewer", 3), ("more", 7), ("done", 0)]));
        assert_eq!(lowered, budget(&[("fewer", 3), ("more", 2)]));
    }

    #[test]
    fn a_gain_is_worth_keeping() {
        let message = budget(&[("a", 2)]).check(&lines(&[("a", 1)])).expect("under the budget");
        assert!(message.contains("--lower"), "{message}");
    }
}
