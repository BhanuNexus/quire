#!/usr/bin/env python3
"""The ratchet: counts of rules that cannot be at zero yet, and may only go down.

Counts the clippy hits of each rule and compares them with packaging/ratchet.toml.
Exit status: 0 at or below the baseline, 1 above it, 2 unusable input.
Make the input as .github/workflows/ratchet.yml does:

  CLIPPY_CONF_DIR=packaging/ratchet cargo clippy --workspace --lib --bins --locked \\
    --message-format=json -- -A clippy::all -A clippy::pedantic -A clippy::nursery \\
    -W clippy::disallowed_methods > clippy.json
"""

import argparse
import json
import os
import re
import sys
import tomllib

HERE = os.path.dirname(os.path.abspath(__file__))

RULES = {
    "unwrap_or_default": ("Result::unwrap_or_default and map_or_default (a failed read becomes empty data)", ["core::result::Result::unwrap_or_default", "core::result::Result::map_or_default"]),
    "wall_clock": (
        "wall-clock calls (SystemTime::now, jiff's now, quire_base::dates' now_local, today, now_fmt, today_ymd)",
        [
            "std::time::SystemTime::now",
            "jiff::Timestamp::now",
            "jiff::ZonedDateTime::now",
            "quire_base::dates::now_local",
            "quire_base::dates::today",
            "quire_base::dates::now_fmt",
            "quire_base::dates::today_ymd",
        ],
    ),
    "env_var": ("std::env::var", ["std::env::var"]),
}
RULE_OF = {path: rule for rule, (_, paths) in RULES.items() for path in paths}
MESSAGE = re.compile(r"^use of a disallowed method `([^`]+)`")


def die(message, code=2):
    print(f"ratchet: {message}", file=sys.stderr)
    sys.exit(code)


def count(lines):
    hits = {rule: set() for rule in RULES}
    crate_of = {}
    artifacts = 0
    for raw in lines:
        raw = raw.strip()
        if not raw.startswith("{"):
            continue
        try:
            obj = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") == "compiler-artifact":
            artifacts += 1
            continue
        if obj.get("reason") != "compiler-message":
            continue
        msg = obj.get("message") or {}
        m = MESSAGE.match(msg.get("message", ""))
        if not m or (msg.get("code") or {}).get("code") != "clippy::disallowed_methods":
            continue
        path = m.group(1)
        if path not in RULE_OF:
            die(f"clippy reports `{path}`, which no rule in ratchet.py owns (is ratchet/clippy.toml out of step?)")
        span = next((s for s in msg.get("spans", []) if s.get("is_primary")), None)
        if span is None:
            continue
        place = (span["file_name"], span["line_start"], span["column_start"])
        rule = RULE_OF[path]
        if place not in hits[rule]:
            hits[rule].add(place)
            crate = re.match(r"((?:crates|apps)/[^/]+)/", span["file_name"])
            per = crate_of.setdefault(rule, {})
            per[crate.group(1) if crate else "(other)"] = per.get(crate.group(1) if crate else "(other)", 0) + 1
    return hits, crate_of, artifacts


def load_baseline(path):
    with open(path, "rb") as f:
        data = tomllib.load(f)
    base = data.get("baseline", {})
    missing = [r for r in RULES if not isinstance(base.get(r), int)]
    extra = [k for k in base if k not in RULES]
    if missing or extra:
        die(f"{path}: [baseline] needs an integer for each of {sorted(RULES)} and nothing else (missing {missing}, unknown {extra})")
    return {r: base[r] for r in RULES}


def report(counts, baseline, crate_of):
    rows = ["| Rule | Count | Baseline | |", "|---|---:|---:|---|"]
    status, notes = 0, []
    for rule, (what, _) in RULES.items():
        n, b = counts[rule], baseline[rule]
        if n > b:
            verdict = f"**{n - b} more than the baseline**"
            status = 1
            notes.append(f"{rule}: {n} > {b}. A new use crept in: remove it, or (if it is right) say why with #[expect] where it applies.")
        elif n < b:
            verdict = f"{b - n} fewer: lower the baseline"
            notes.append(f"{rule}: {n} < {b}. Lower `{rule}` to {n} in packaging/ratchet.toml (one line)." + (" It is 0: move the rule into clippy.toml." if n == 0 else ""))
        else:
            verdict = "at the baseline"
        rows.append(f"| {what} | {n} | {b} | {verdict} |")
    detail = []
    for rule in RULES:
        per = crate_of.get(rule, {})
        if per:
            top = ", ".join(f"{c} {k}" for c, k in sorted(per.items(), key=lambda kv: (-kv[1], kv[0])))
            detail.append(f"- `{rule}`: {top}")
    text = "\n".join(rows)
    if detail:
        text += "\n\nBy crate:\n" + "\n".join(detail)
    return text, status, notes


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("clippy_json", help="the output of the clippy command above")
    ap.add_argument("--baseline", default=os.path.join(HERE, "ratchet.toml"))
    ap.add_argument("--summary", help="append the table to this file (GITHUB_STEP_SUMMARY)")
    args = ap.parse_args(argv)
    try:
        with open(args.clippy_json, encoding="utf-8", errors="replace") as f:
            hits, crate_of, artifacts = count(f)
    except OSError as e:
        die(str(e))
    if artifacts == 0:
        die("no compiler-artifact lines in the clippy output: did the build run, with --message-format=json?")
    counts = {rule: len(keys) for rule, keys in hits.items()}
    text, status, notes = report(counts, load_baseline(args.baseline), crate_of)
    print(text)
    for n in notes:
        print(n)
    if args.summary:
        with open(args.summary, "a", encoding="utf-8") as f:
            f.write("## Ratchet\n\n" + text + "\n" + "".join(f"\n{n}\n" for n in notes))
    return status


if __name__ == "__main__":
    sys.exit(main())
