// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![expect(clippy::print_stdout, reason = "each check reports as soon as it ends, because the whole gate takes minutes")]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::repository;

const BRANCH_A_PULL_REQUEST_MERGES_INTO: &str = "origin/main";
const LITE_CRATES: [&str; 2] = ["quire-desktop", "quire-cli"];
const TESTS_BEHIND_FEATURES: [(&str, &str, &str); 3] = [
    ("tests pdf rendering", "quire-pdf", "render"),
    ("tests ai providers", "quire-intel", "remote-llm"),
    ("tests ai downloads", "quire-ai", "client"),
];
const LINES_OF_A_FAILURE_SHOWN: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    ChangedCrates,
    Workspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Scripts,
    Lint,
    Test,
}

impl Stage {
    pub(crate) const ALL: [Self; 3] = [Self::Scripts, Self::Lint, Self::Test];

    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "scripts" => Some(Self::Scripts),
            "lint" => Some(Self::Lint),
            "test" => Some(Self::Test),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Check {
    name: &'static str,
    command: Vec<String>,
    warnings_fail_rustdoc: bool,
}

impl Check {
    fn new(name: &'static str, command: &str) -> Self {
        Self { name, command: command.split_whitespace().map(str::to_owned).collect(), warnings_fail_rustdoc: false }
    }

    fn for_crates(name: &'static str, command: &str, crates: &[String], flags: &str) -> Self {
        let mut check = Self::new(name, command);
        check.command.extend(crates.iter().flat_map(|name| ["-p".to_owned(), name.clone()]));
        check.command.extend(flags.split_whitespace().map(str::to_owned));
        check
    }

    fn log_file(&self) -> String {
        format!("{}.log", self.name.replace(' ', "-"))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Passed,
    Failed { log: PathBuf, end_of_log: String },
    Skipped(String),
}

pub(crate) fn run(root: &Path, scope: Scope, stages: &[Stage]) -> Result<String, String> {
    let crates = match scope {
        Scope::ChangedCrates => changed_crates(root)?,
        Scope::Workspace => workspace_crates(root)?,
    };
    let logs = root.join("target").join("gate");
    std::fs::create_dir_all(&logs).map_err(|e| format!("can't make {}: {e}", logs.display()))?;
    let mut outcomes = Vec::new();
    for stage in stages {
        outcomes.extend(match stage {
            Stage::Scripts => run_side_by_side(root, &logs, &script_checks(root)?),
            Stage::Lint => run_in_turn(root, &logs, &lint_checks(&crates)),
            Stage::Test => run_in_turn(root, &logs, &test_checks(&crates)),
        });
    }
    summary(&outcomes)
}

fn script_checks(root: &Path) -> Result<Vec<Check>, String> {
    let this_program = std::env::current_exe().map_err(|e| format!("can't find this program: {e}"))?;
    let shell_scripts = repository::files(root, "*.sh")?.join(" ");
    let mut checks: Vec<Check> = [
        ("format", "cargo fmt --all -- --check"),
        ("layering", "python3 -I packaging/check-layering.py"),
        ("layering tests", "python3 -I packaging/test-check-layering.py"),
        ("design notes", "packaging/check-design-notes.sh"),
        ("design notes tests", "packaging/test-check-design-notes.sh"),
        ("comment labels", "packaging/check-comment-labels.sh"),
        ("comment labels tests", "packaging/test-check-comment-labels.sh"),
        ("affected crates tests", "python3 -I packaging/test-affected-crates.py"),
        ("changelog tests", "python3 -I packaging/test-check-changelog.py"),
        ("ratchet tests", "python3 -I packaging/test-ratchet.py"),
        ("model pin tests", "python3 -I packaging/test-pin-models.py"),
        ("release files tests", "packaging/test-release-files.sh"),
        ("ci green tests", "packaging/test-check-ci-green.sh"),
        ("engine archive tests", "packaging/test-unpack-engine.sh"),
        ("licences and advisories", "cargo-deny check advisories bans licenses sources"),
        ("spelling", "typos"),
        ("workflows", "pipx run zizmor==1.34.0 --offline .github/workflows/"),
    ]
    .map(|(name, command)| Check::new(name, command))
    .into();
    checks.push(Check::new("shell scripts", &format!("shellcheck --severity=error {shell_scripts}")));
    for own_command in ["comments", "guides"] {
        checks.push(Check {
            name: own_command,
            command: vec![this_program.display().to_string(), own_command.into()],
            warnings_fail_rustdoc: false,
        });
    }
    Ok(checks)
}

fn lint_checks(crates: &[String]) -> Vec<Check> {
    if crates.is_empty() {
        return Vec::new();
    }
    let lite = only_lite(crates);
    let mut checks = vec![Check::for_crates("clippy", "cargo clippy", crates, "--all-targets --locked -- -D warnings")];
    if !lite.is_empty() {
        checks.push(Check::for_crates("clippy lite", "cargo clippy --no-default-features", &lite, "--all-targets --locked -- -D warnings"));
    }
    let mut docs = Check::for_crates("rustdoc", "cargo doc --no-deps --document-private-items --locked", crates, "");
    docs.warnings_fail_rustdoc = true;
    checks.push(docs);
    checks
}

fn test_checks(crates: &[String]) -> Vec<Check> {
    if crates.is_empty() {
        return Vec::new();
    }
    let lite = only_lite(crates);
    let mut checks = vec![Check::for_crates("tests", "cargo test --locked --no-fail-fast", crates, "")];
    if !lite.is_empty() {
        checks.push(Check::for_crates("tests lite", "cargo test --locked --no-fail-fast --no-default-features", &lite, ""));
    }
    for (name, crate_name, features) in TESTS_BEHIND_FEATURES {
        if crates.iter().any(|changed| changed == crate_name) {
            checks.push(Check::new(name, &format!("cargo test -p {crate_name} --features {features} --locked --no-fail-fast")));
        }
    }
    checks
}

fn only_lite(crates: &[String]) -> Vec<String> {
    crates.iter().filter(|name| LITE_CRATES.contains(&name.as_str())).cloned().collect()
}

#[expect(clippy::needless_collect, reason = "every check must have started before the first one is waited for")]
fn run_side_by_side(root: &Path, logs: &Path, checks: &[Check]) -> Vec<(&'static str, Outcome)> {
    std::thread::scope(|scope| {
        let running: Vec<_> = checks.iter().map(|check| (check.name, scope.spawn(|| run_one(root, logs, check)))).collect();
        running
            .into_iter()
            .map(|(name, check)| {
                let outcome = check.join().unwrap_or_else(|_| Outcome::Skipped("the check's thread stopped".to_owned()));
                (name, outcome)
            })
            .collect()
    })
}

fn run_in_turn(root: &Path, logs: &Path, checks: &[Check]) -> Vec<(&'static str, Outcome)> {
    checks.iter().map(|check| (check.name, run_one(root, logs, check))).collect()
}

fn run_one(root: &Path, logs: &Path, check: &Check) -> Outcome {
    let started = Instant::now();
    let outcome = outcome_of(root, &logs.join(check.log_file()), check).unwrap_or_else(Outcome::Skipped);
    let word = match outcome {
        Outcome::Passed => "ok     ",
        Outcome::Failed { .. } => "FAILED ",
        Outcome::Skipped(_) => "skipped",
    };
    println!("{word} {} ({:.0} s)", check.name, started.elapsed().as_secs_f32());
    outcome
}

#[expect(clippy::disallowed_methods, reason = "a repository tool, never shipped: it starts the checks")]
fn outcome_of(root: &Path, log: &Path, check: &Check) -> Result<Outcome, String> {
    let output = File::create(log).map_err(|e| format!("can't write {}: {e}", log.display()))?;
    let errors = output.try_clone().map_err(|e| format!("can't write {}: {e}", log.display()))?;
    let (program, arguments) = check.command.split_first().ok_or_else(|| "the check has no command".to_owned())?;
    let mut command = Command::new(program);
    command.args(arguments).current_dir(root).stdin(Stdio::null()).stdout(output).stderr(errors);
    if check.warnings_fail_rustdoc {
        command.env("RUSTDOCFLAGS", "-D warnings");
    }
    match command.status() {
        Ok(status) if status.success() => Ok(Outcome::Passed),
        Ok(_) => {
            let text = String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).into_owned();
            Ok(Outcome::Failed { log: log.to_owned(), end_of_log: last_lines(&text, LINES_OF_A_FAILURE_SHOWN) })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!("{program} is not installed")),
        Err(e) => Err(format!("can't start {program}: {e}")),
    }
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

fn summary(outcomes: &[(&'static str, Outcome)]) -> Result<String, String> {
    let mut failures = Vec::new();
    let mut skipped = Vec::new();
    for (name, outcome) in outcomes {
        match outcome {
            Outcome::Passed => {}
            Outcome::Failed { log, end_of_log } => {
                failures.push(format!("{name} failed; the whole log is {}\n{end_of_log}", log.display()));
            }
            Outcome::Skipped(why) => skipped.push(format!("not checked: {name}, because {why}")),
        }
    }
    if !failures.is_empty() {
        return Err(failures.into_iter().chain(skipped).collect::<Vec<_>>().join("\n\n"));
    }
    let passed = format!("{} checks passed", outcomes.len() - skipped.len());
    Ok(std::iter::once(passed).chain(skipped).collect::<Vec<_>>().join("\n"))
}

#[expect(clippy::disallowed_methods, reason = "a repository tool, never shipped: the script knows which crates a change reaches")]
fn changed_crates(root: &Path) -> Result<Vec<String>, String> {
    let list = root.join("target").join("changed-files.txt");
    let mut files = repository::files_changed_since_branching(root, BRANCH_A_PULL_REQUEST_MERGES_INTO)?.join("\n");
    files.push('\n');
    std::fs::create_dir_all(root.join("target")).map_err(|e| format!("can't make target: {e}"))?;
    std::fs::write(&list, files).map_err(|e| format!("can't write {}: {e}", list.display()))?;
    let output = Command::new("python3")
        .current_dir(root)
        .args(["-I", "packaging/affected-crates.py", "--files"])
        .arg(&list)
        .output()
        .map_err(|e| format!("can't run python3: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim_end().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).lines().map(str::to_owned).collect())
}

fn workspace_crates(root: &Path) -> Result<Vec<String>, String> {
    let manifests = ["crates/*/Cargo.toml", "apps/*/Cargo.toml", "tools/*/Cargo.toml"];
    let mut names = Vec::new();
    for pattern in manifests {
        names.extend(repository::files(root, pattern)?.iter().filter_map(|path| path.split('/').nth(1)).map(str::to_owned));
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(checks: &[Check]) -> Vec<&'static str> {
        checks.iter().map(|check| check.name).collect()
    }

    #[test]
    fn a_change_that_reaches_no_crate_builds_nothing() {
        assert!(lint_checks(&[]).is_empty() && test_checks(&[]).is_empty());
    }

    #[test]
    fn lite_is_checked_only_when_an_app_with_a_lite_edition_changed() {
        assert_eq!(names(&lint_checks(&["quire-base".into()])), ["clippy", "rustdoc"]);
        assert_eq!(names(&lint_checks(&["quire-cli".into()])), ["clippy", "clippy lite", "rustdoc"]);
        assert_eq!(names(&test_checks(&["quire-pdf".into(), "quire-cli".into()])), ["tests", "tests lite", "tests pdf rendering"]);
    }

    #[test]
    fn a_crate_with_tests_behind_a_feature_runs_them() {
        assert_eq!(names(&test_checks(&["quire-intel".into()])), ["tests", "tests ai providers"]);
    }

    #[test]
    fn a_check_that_could_not_run_is_named_and_never_counted_as_passed() {
        let outcomes = [("format", Outcome::Passed), ("spelling", Outcome::Skipped("typos is not installed".into()))];
        assert_eq!(summary(&outcomes).unwrap(), "1 checks passed\nnot checked: spelling, because typos is not installed");
    }

    #[test]
    fn one_failure_fails_the_gate_and_shows_the_end_of_its_log() {
        let failed = Outcome::Failed { log: "target/gate/tests.log".into(), end_of_log: last_lines("a\nb\nc", 2) };
        let message = summary(&[("format", Outcome::Passed), ("tests", failed)]).unwrap_err();
        assert!(message.contains("tests failed") && message.ends_with("b\nc"), "{message}");
    }
}
