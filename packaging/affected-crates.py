#!/usr/bin/env python3
"""Which workspace crates does a change affect? Builds nothing.

Prints the crates whose files changed and every workspace crate that depends on
them. Give --base and --head, or --files.

With --format github it prints key=value lines for $GITHUB_OUTPUT:
  everything  a file that every crate depends on changed
  crates      the names, separated by spaces
  rust        the lint and perf jobs have work
  packaging   packaging/ or a workflow changed
  lite        quire-desktop or quire-cli is affected
  pdf         quire-pdf is affected
  eval        quire-cli is affected
"""

import argparse
import json
import os
import re
import subprocess
import sys
from typing import NamedTuple

EVERYTHING_FILES = {"Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml"}
EVERYTHING_PREFIXES = (".cargo/", ".config/", ".github/workflows/")
LINT_AND_PERF_INPUTS_OUTSIDE_CRATES = {"clippy.toml", "rustfmt.toml", "packaging/perf-check.py"}
DIRS_NO_OTHER_CRATE_USES = ("tests", "benches", "examples")

INCLUDE_RE = re.compile(r'\binclude(?:_str|_bytes)?!\s*\(\s*"([^"\n]+)"')
LITERAL_RE = re.compile(r'"([^"\n]*\.\.[^"\n]*)"')


class FilesReadBySources(NamedTuple):
    included_from_outside: dict
    found_through_manifest_dir: dict
    included_anywhere: set


class Affected(NamedTuple):
    crates: list
    everything: bool
    lint_config: bool
    packaging: bool


def die(message, code=2):
    print(f"affected-crates: {message}", file=sys.stderr)
    sys.exit(code)


def crate_dirs(meta):
    root = meta["workspace_root"]
    return {
        p["name"]: os.path.relpath(os.path.dirname(p["manifest_path"]), root).replace(os.sep, "/")
        for p in meta["packages"]
    }


def files_read_by_sources(root, dirs):
    read = FilesReadBySources({}, {}, set())
    for crate, d in dirs.items():
        base = os.path.join(root, d)
        for folder, _subdirs, files in os.walk(base):
            if os.sep + "target" + os.sep in folder + os.sep:
                continue
            for name in files:
                if not name.endswith(".rs"):
                    continue
                path = os.path.join(folder, name)
                try:
                    with open(path, encoding="utf-8", errors="replace") as f:
                        lines = f.read().splitlines()
                except OSError:
                    continue
                for line in lines:
                    for lit in INCLUDE_RE.findall(line):
                        target = os.path.normpath(os.path.join(folder, lit))
                        read.included_anywhere.add(os.path.relpath(target, root).replace(os.sep, "/"))
                        add_if_outside_crate(read.included_from_outside, root, d, target, crate)
                    if "CARGO_MANIFEST_DIR" in line:
                        for lit in LITERAL_RE.findall(line):
                            target = os.path.normpath(os.path.join(base, lit.lstrip("/")))
                            add_if_outside_crate(read.found_through_manifest_dir, root, d, target, crate)
    return read


def add_if_outside_crate(table, root, crate_dir, target, crate):
    rel = os.path.relpath(target, root).replace(os.sep, "/")
    if rel.startswith("..") or rel == crate_dir or rel.startswith(crate_dir + "/"):
        return
    table.setdefault(rel, set()).add(crate)


def under(path, prefix):
    return path == prefix or path.startswith(prefix + "/")


def affected(meta, changed, root=None):
    root = root or meta["workspace_root"]
    dirs = crate_dirs(meta)
    members = set(dirs)
    deps = {
        p["name"]: {d["name"] for d in p["dependencies"] if d["name"] in members}
        for p in meta["packages"]
    }
    changed = sorted({c.strip().strip('"') for c in changed if c.strip()})
    everything = any(c in EVERYTHING_FILES or c.startswith(EVERYTHING_PREFIXES) for c in changed)
    lint_config = any(c in LINT_AND_PERF_INPUTS_OUTSIDE_CRATES for c in changed)
    packaging = any(c.startswith("packaging/") or c.startswith(".github/workflows/") for c in changed)
    if everything:
        return Affected(sorted(members), everything=True, lint_config=True, packaging=True)

    read = files_read_by_sources(root, dirs)
    hit, hit_without_dependents = set(), set()
    for c in changed:
        owner = None
        for crate, d in dirs.items():
            if under(c, d) and (owner is None or len(d) > len(dirs[owner])):
                owner = crate
        if owner:
            parts = c[len(dirs[owner]) + 1 :].split("/")
            doc_only = (
                c.endswith(".md")
                and c not in read.included_anywhere
                and parts[0] not in DIRS_NO_OTHER_CRATE_USES
                and "testdata" not in parts
                and "fixtures" not in parts
            )
            if not doc_only:
                (hit_without_dependents if parts[0] in DIRS_NO_OTHER_CRATE_USES else hit).add(owner)
        for prefix, crates in read.included_from_outside.items():
            if under(c, prefix):
                hit |= crates
        for prefix, crates in read.found_through_manifest_dir.items():
            if under(c, prefix):
                hit_without_dependents |= crates
    grow = True
    while grow:
        grow = False
        for name in members - hit:
            if deps[name] & hit:
                hit.add(name)
                grow = True
    return Affected(sorted(hit | hit_without_dependents), everything, lint_config, packaging)


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--base", help="with --head: the changes since the merge base, as a pull request shows them")
    ap.add_argument("--head")
    ap.add_argument("--files", help="a file with one changed path per line (- for stdin)")
    ap.add_argument("--metadata", help="a saved `cargo metadata --no-deps` JSON file (default: run cargo)")
    ap.add_argument("--format", choices=["lines", "github"], default="lines")
    args = ap.parse_args(argv)

    if args.files:
        if args.files == "-":
            text = sys.stdin.read()
        else:
            with open(args.files, encoding="utf-8") as f:
                text = f.read()
        changed = text.splitlines()
    elif args.base and args.head:
        out = subprocess.run(
            ["git", "diff", "--name-only", f"{args.base}...{args.head}"],
            check=False, capture_output=True, text=True,
        )
        if out.returncode != 0:
            die(f"git diff failed: {out.stderr.strip()}")
        changed = out.stdout.splitlines()
    else:
        die("give --base and --head, or --files")

    try:
        if args.metadata:
            with open(args.metadata, encoding="utf-8") as f:
                meta = json.load(f)
        else:
            out = subprocess.run(
                ["cargo", "metadata", "--no-deps", "--format-version", "1", "--offline"],
                check=True, capture_output=True, text=True,
            )
            meta = json.loads(out.stdout)
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        die(f"cannot get cargo metadata: {e} {getattr(e, 'stderr', '') or ''}")

    crates, everything, lint_config, packaging = affected(meta, changed)
    if args.format == "lines":
        print("\n".join(crates))
        return 0
    flag = lambda b: "true" if b else "false"  # noqa: E731
    print(f"everything={flag(everything)}")
    print(f"crates={' '.join(crates)}")
    print(f"rust={flag(bool(crates) or lint_config)}")
    print(f"packaging={flag(packaging)}")
    print(f"lite={flag('quire-desktop' in crates or 'quire-cli' in crates)}")
    print(f"pdf={flag('quire-pdf' in crates)}")
    print(f"eval={flag('quire-cli' in crates)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
