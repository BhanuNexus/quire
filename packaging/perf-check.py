#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 The Quire contributors
# SPDX-License-Identifier: AGPL-3.0-or-later
"""The design §9 speed budgets on an optimised build (the CI `perf` job).

    packaging/perf-check.py --cli target/perf/quire-cli --app target/perf/quire --server target/perf/quire-sync-server

`--app` is the desktop built with `--features bench`; it needs a display
(CI runs Xvfb). Each measure is a median: the CLI suites take the median of
`--runs` runs inside one process, the desktop runs are separate processes and
this takes the median of their results. A measure fails when it is over its
budget times MARGIN. Writes a Markdown table to $GITHUB_STEP_SUMMARY
when that is set, and exits 1 when anything is over.

`--server` adds the sync rows of docs/design/0.14-sync-speed.md §2 (Linux
only): a vault of `--sync-notes` notes from `quire-cli bench vault`, its
first sync to a local `quire-sync-server`, the pass right after it, idle
`sync once` runs (wall time, bytes read and written, peak memory), another
device joining, the migration of a 0.13 state file, and a first sync to a
sync folder. `--index-notes` adds the index startup rows on a vault of that
many notes. Rows with a budget in SYNC_ENFORCED and INDEX_ENFORCED fail like
the rows above, at the 10k-note size CI runs; the others only report.
"""

import argparse
import http.client
import http.server
import json
import math
import os
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from typing import NamedTuple

MARGIN = 1.25

BUDGETS = {
    ("index", "build_2000_ms"): (420, "Index build, 2,000 notes"),
    ("search", "bm25_p50_ms"): (10, "Search, 2,000 notes (p50)"),
    ("sections", "p50_ms"): (15, "Section search, 2,000 notes (p50)"),
    ("sections", "p95_ms"): (None, "Section search, 2,000 notes (p95)"),
    ("semantic", "scan_p50_ms"): (None, "Semantic scan alone (part of section search)"),
    ("semantic", "passages"): (None, "Passages scanned (count)"),
    ("mcp", "view_p50_ms"): (10, "MCP `view`, 10k notes (p50)"),
    ("mcp", "search_p95_ms"): (50, "MCP `search`, 10k notes (p95)"),
    ("mcp", "ask_p95_ms"): (None, "MCP `ask`, 10k notes (p95)"),
    ("mcp", "search_prefix_p95_ms"): (None, "MCP `search` for a one-character prefix, 10k notes (p95)"),
    ("mcp", "search_keyword_p95_ms"): (None, "MCP `search`, 10k notes, keywords only (p95)"),
    ("mcp", "ask_keyword_p95_ms"): (None, "MCP `ask`, 10k notes, keywords only (p95)"),
    ("mcp", "search_restricted_p95_ms"): (60, "MCP `search`, 10k notes, 10% denied (p95)"),
    ("mcp", "ask_restricted_p95_ms"): (60, "MCP `ask`, 10k notes, 10% denied (p95)"),
    ("mcp", "search_prefix_restricted_p95_ms"): (None, "MCP `search` for a one-character prefix, 10% denied (p95)"),
    ("mcp", "view_build_p50_ms"): (50, "An agent view's build, 10k notes (p50)"),
    ("mcp", "view_heap_bytes"): (None, "An agent view's memory, 10k notes (bytes)"),
    ("mcp", "list_p50_ms"): (30, "MCP `list`, 10k notes (p50)"),
    ("mcp", "tags_p50_ms"): (30, "MCP `tags`, 10k notes (p50)"),
    ("mcp", "properties_p50_ms"): (30, "MCP `properties`, 10k notes (p50)"),
    ("mcp", "tasks_p50_ms"): (30, "MCP `tasks`, 10k notes (p50)"),
    ("mcp", "links_p50_ms"): (30, "MCP `links`, 10k notes (p50)"),
    ("mcp", "vault_info_p50_ms"): (30, "MCP `vault_info`, 10k notes (p50)"),
    ("mcp", "query_view_p50_ms"): (30, "MCP `query_view`, 10k notes (p50)"),
    ("pdf", "text_per_page_p50_ms"): (50, "PDF text extraction per page (p50)"),
    ("pdf", "text_per_page_max_ms"): (None, "PDF text extraction per page (worst PDF)"),
    ("mcp-pdfs", "first_answer_200_pdfs_ms"): (500, "MCP start to first search answer, 200 new PDFs"),
    ("mcp-pdfs", "all_read_200_pdfs_ms"): (None, "MCP start until all 200 PDFs are searchable"),
    ("startup", "first_frame_ms"): (None, "Startup to first frame, 10k notes"),
    ("startup", "empty_first_frame_ms"): (None, "Startup to first frame, empty vault"),
    ("startup", "vault_cost_ms"): (20, "Startup: what 10k notes add before the first frame"),
    ("typing", "indexing_p50_ms"): (None, "Keystroke to frame while 10k notes are first indexed (p50)"),
    ("typing", "p50_ms"): (None, "Keystroke to frame, 100 KB note, jobs on (p50)"),
    ("typing", "p95_ms"): (10, "Keystroke to frame, 100 KB note, jobs on (p95)"),
    ("typing", "p99_ms"): (16, "Keystroke to frame, 100 KB note, jobs on (p99)"),
    ("canvas", "frame_p50_ms"): (8, "Canvas, 1,000 cards: pan/zoom frame (p50)"),
    ("canvas", "frame_max_ms"): (None, "Canvas, 1,000 cards: worst frame"),
}

STORAGE_CALLS_PER_FOLDER = 3
READS_OF_THE_POLICY_FILE = 2
FOLDERS_IN_THE_MCP_SUITE = 50
LISTING_CALLS = FOLDERS_IN_THE_MCP_SUITE * STORAGE_CALLS_PER_FOLDER + READS_OF_THE_POLICY_FILE
CALLS_FOR_THE_LINKED_NOTE = 5
CALLS_FOR_THE_ZONES_FOLDERS = 7
EXACT_COUNTS = {
    ("mcp", "list_storage_calls"): (LISTING_CALLS, "MCP `list`: storage calls"),
    ("mcp", "tags_storage_calls"): (LISTING_CALLS, "MCP `tags`: storage calls"),
    ("mcp", "properties_storage_calls"): (LISTING_CALLS, "MCP `properties`: storage calls"),
    ("mcp", "tasks_storage_calls"): (LISTING_CALLS, "MCP `tasks`: storage calls"),
    ("mcp", "links_storage_calls"): (LISTING_CALLS + CALLS_FOR_THE_LINKED_NOTE, "MCP `links`: storage calls"),
    ("mcp", "vault_info_storage_calls"): (LISTING_CALLS + CALLS_FOR_THE_ZONES_FOLDERS, "MCP `vault_info`: storage calls"),
    ("mcp", "query_view_storage_calls"): (LISTING_CALLS, "MCP `query_view`: storage calls"),
}


class VaultBudget(NamedTuple):
    at_10k_notes: float | None
    at_50k_notes: float | None
    unit: str
    label: str


SYNC_BUDGETS = {
    "first_sync_ms": VaultBudget(6100, 30000, "ms", "First sync to a local server"),
    "first_sync_requests": VaultBudget(None, None, "", "same: push requests (exact; fails above its bound)"),
    "first_sync_push_mb": VaultBudget(None, None, "MB", "same: request bytes pushed"),
    "pass_after_first_ms": VaultBudget(385, 600, "ms", "Pass right after the first sync"),
    "idle_wall_ms": VaultBudget(385, 600, "ms", "Idle `sync once` against a local server: wall (median)"),
    "idle_read_mb": VaultBudget(8, 40, "MB", "same: bytes read"),
    "idle_written_kb": VaultBudget(4, 4, "KB", "same: bytes written"),
    "idle_peak_mb": VaultBudget(60, 200, "MB", "same: peak memory"),
    "join_ms": VaultBudget(None, None, "ms", "Another device joining: its first pass"),
    "join_peak_mb": VaultBudget(None, None, "MB", "same: peak memory"),
    "join_fsyncs": VaultBudget(None, None, "", "same: fsync and fdatasync calls (with strace)"),
    "migration_ms": VaultBudget(None, 10000, "ms", "The pass that migrates a 0.13 state file"),
    "folder_first_sync_ms": VaultBudget(None, None, "ms", "First sync to a sync folder"),
    "folder_first_sync_fsyncs": VaultBudget(None, None, "", "same: fsync and fdatasync calls (with strace)"),
}

PROFILE_THE_SYNC_BUDGETS_WERE_SET_ON = "words"
NOTES_PER_PUSH = 1000
BYTES_PER_PUSH = 4 * 1024 * 1024
SPARE_REQUESTS = 10

SYNC_ENFORCED = {"pass_after_first_ms", "idle_wall_ms", "idle_read_mb", "idle_written_kb", "idle_peak_mb"}

INDEX_BUDGETS = {
    "warm_keyword_ms": VaultBudget(500, 2000, "ms", "Warm start to keyword search complete (nothing changed)"),
    "warm_complete_ms": VaultBudget(1000, 4000, "ms", "Warm start to texts and backlinks complete"),
    "warm_files_opened": VaultBudget(0, 0, "", "Warm start: vault files opened (exact)"),
    "warm_peak_mb": VaultBudget(None, None, "MB", "Warm start: peak memory (`quire-cli index`)"),
    "cold_keyword_ms": VaultBudget(2300, 10500, "ms", "Cold start (no cache) to keyword search complete"),
    "cold_complete_ms": VaultBudget(None, None, "ms", "Cold start to backlinks complete"),
    "cold_files_opened": VaultBudget(None, None, "", "Cold start: vault files opened (exact)"),
    "cold_peak_mb": VaultBudget(200, 800, "MB", "Index peak memory, keyword (cold start)"),
    "cache_write_ms": VaultBudget(1000, 5000, "ms", "Writing the cache after a cold start"),
    "cache_flushes": VaultBudget(None, None, "", "same: flushes (exact)"),
    "cache_mb": VaultBudget(None, None, "MB", "Index cache on disk (budget: 1.2 x the vault)"),
    "mcp_warm_start_ms": VaultBudget(1000, 3000, "ms", "MCP stdio start to full note count (warm)"),
    "mcp_cold_start_ms": VaultBudget(None, None, "ms", "MCP stdio start to full note count (no cache)"),
}

INDEX_ENFORCED = {"warm_keyword_ms", "warm_complete_ms", "warm_files_opened", "cache_write_ms", "cache_mb", "mcp_warm_start_ms"}
INDEX_EXACT = {"warm_files_opened"}


def bytes_under(path):
    total = 0
    for d, _, files in os.walk(path):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(d, f))
            except OSError:
                pass
    return total


def make_files_an_hour_old(folder):
    an_hour_ago = time.time() - 3600
    for d, _, files in os.walk(folder):
        for f in files:
            os.utime(os.path.join(d, f), (an_hour_ago, an_hour_ago))


def mcp_start_ms_and_note_count(cli, vault, env):
    init = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "perf", "version": "1"}},
    }
    start = time.monotonic()
    p = subprocess.Popen([cli, "mcp", vault], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    try:
        p.stdin.write(json.dumps(init) + "\n")
        p.stdin.flush()
        line = p.stdout.readline()
        ms = (time.monotonic() - start) * 1000
    finally:
        p.stdin.close()
        p.wait(timeout=120)
    text = json.loads(line)["result"]["instructions"]
    count = int(text.split(" notes)")[0].rsplit("(", 1)[1])
    return ms, count


def index_suite(a):
    res = {}
    n = a.index_notes
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ)
        for k in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
            env[k] = os.path.join(tmp, k.lower())
        env["HOME"] = tmp
        vault = os.path.join(tmp, "vault")
        subprocess.run([a.cli, "bench", "vault", vault, str(n), "--profile", a.index_profile], check=True, capture_output=True)
        make_files_an_hour_old(vault)
        vault_bytes = bytes_under(vault)
        big_md = 1
        expected = n + big_md

        def timings():
            m = Measured([a.cli, "index", vault, "--timings", "--json"], env)
            rows = [json.loads(x) for x in m.stdout.splitlines() if x.startswith("{")]
            if not rows:
                raise RuntimeError(f"`index --timings --json` printed no timings:\n{m.stdout[-2000:]}")
            return rows[-1]

        def clear():
            Measured([a.cli, "cache", "clear", vault], env)

        def warm_the_page_cache():
            clear()
            timings()

        warm_the_page_cache()
        for _ in range(a.runs):
            clear()
            t = timings()
            res.setdefault("cold_keyword_ms", []).append(t["keyword_ms"])
            res.setdefault("cold_complete_ms", []).append(t["total_ms"])
            res.setdefault("cold_files_opened", []).append(t["files_opened"])
            res.setdefault("cold_peak_mb", []).append(t["peak_mb"])
            res.setdefault("cache_write_ms", []).append(t["write_ms"])
            res.setdefault("cache_flushes", []).append(t["flushes"])
        res["cache_mb"] = [bytes_under(os.path.join(vault, ".quire", "cache", "index")) / 1e6]
        for _ in range(a.runs):
            t = timings()
            if t["notes"] != expected:
                raise RuntimeError(f"a warm start indexed {t['notes']} notes, not {expected}")
            res.setdefault("warm_keyword_ms", []).append(t["keyword_ms"])
            res.setdefault("warm_complete_ms", []).append(t["total_ms"])
            res.setdefault("warm_files_opened", []).append(t["files_opened"])
            res.setdefault("warm_peak_mb", []).append(t["peak_mb"])
        for _ in range(a.runs):
            ms, count = mcp_start_ms_and_note_count(a.cli, vault, env)
            if count != expected:
                raise RuntimeError(f"MCP started with {count} notes, not {expected}")
            res.setdefault("mcp_warm_start_ms", []).append(ms)
        for _ in range(max(1, a.runs // 2)):
            clear()
            ms, count = mcp_start_ms_and_note_count(a.cli, vault, env)
            if count != expected:
                raise RuntimeError(f"MCP started with {count} notes, not {expected}")
            res.setdefault("mcp_cold_start_ms", []).append(ms)
    res["vault_mb"] = [vault_bytes / 1e6]
    return res


def index_report(a, res):
    col = 0 if a.index_notes <= 10000 else 1
    med = {k: statistics.median(v) for k, v in res.items() if v}
    failed = []
    table = [
        f"| Measure ({a.index_notes:,} notes, `{a.index_profile}` vault, {med.get('vault_mb', 0):.0f} MB) | Budget | Fails above | Median | |",
        "|---|---:|---:|---:|---|",
    ]
    for key, (b10, b50, unit, label) in INDEX_BUDGETS.items():
        enforced = col == 0 and key in INDEX_ENFORCED
        if key not in med:
            table.append(f"| {label} | | | not measured | |")
            if enforced:
                failed.append(f"{label}: not measured")
            continue
        v = med[key]
        budget = (b10, b50)[col]
        if key == "cache_mb":
            budget = round(1.2 * med.get("vault_mb", 0), 1)
        shown = "" if budget is None else f"{budget} {unit}".strip()
        limit = None
        if enforced and budget is not None:
            limit = budget if key in INDEX_EXACT else budget * MARGIN
        cap = "" if limit is None else f"{limit:g} {unit}".strip()
        if limit is not None:
            verdict = "ok" if v <= limit else "**over**"
            if v > limit:
                failed.append(f"{label}: {f'{v:.2f} {unit}'.strip()} (fails above {cap})")
        else:
            verdict = "report only" if budget is None or v <= budget else "over (report only)"
        table.append(f"| {label} | {shown} | {cap} | {v:,.2f} {unit} | {verdict} |")
    return "\n".join(table), failed, med


CAPS_WHERE_THE_BUDGET_IS_RELATIVE = {("startup", "first_frame_ms"): 1500}


def lines(cmd, env=None, timeout=900):
    out = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=timeout, check=False)
    if out.returncode != 0:
        print(f"::error::{' '.join(cmd)} failed ({out.returncode}):\n{out.stderr[-3000:]}", file=sys.stderr)
        return []
    rows = []
    for line in out.stdout.splitlines():
        line = line.strip()
        if line.startswith("{"):
            rows.append(json.loads(line))
    return rows


REAPER = """
import json, os, signal, subprocess, sys, time
def io():
    try:
        with open("/proc/self/io", encoding="ascii") as f:
            return {k: int(v) for k, v in (line.split(":") for line in f)}
    except OSError:
        return None
result, timeout, cmd = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
before = io()
start = time.monotonic()
p = subprocess.Popen(cmd)
signal.signal(signal.SIGALRM, lambda *_: p.kill())
signal.alarm(timeout)
_, status, usage = os.wait4(p.pid, 0)
wall_ms = (time.monotonic() - start) * 1000
after = io()
signal.alarm(0)
delta = None if before is None or after is None else {k: after[k] - before[k] for k in after if k in before}
with open(result, "w", encoding="utf-8") as f:
    json.dump({"code": os.waitstatus_to_exitcode(status), "wall_ms": wall_ms, "maxrss_kb": usage.ru_maxrss, "io": delta}, f)
"""


class Measured:

    def __init__(self, cmd, env, timeout=1800):
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err, tempfile.TemporaryDirectory() as tmp:
            result = os.path.join(tmp, "result.json")
            reaper = subprocess.run(
                [sys.executable, "-I", "-c", REAPER, result, str(timeout), *cmd],
                env=env,
                stdout=out,
                stderr=err,
                check=False,
            )
            out.seek(0)
            err.seek(0)
            self.stdout = out.read().decode(errors="replace")
            self.stderr = err.read().decode(errors="replace")
            if reaper.returncode != 0:
                raise RuntimeError(f"measuring {' '.join(cmd)} failed ({reaper.returncode}):\n{self.stderr[-3000:]}")
            with open(result, encoding="utf-8") as f:
                r = json.load(f)
        self.returncode = r["code"]
        self.wall_ms = r["wall_ms"]
        self.peak_mb = r["maxrss_kb"] * 1024 / 1e6
        self.io = r["io"]
        if self.returncode != 0:
            raise RuntimeError(f"{' '.join(cmd)} failed ({self.returncode}):\n{self.stderr[-3000:]}")


class PushCountingProxy:

    def __init__(self, upstream_port):
        self.pushes = 0
        self.push_bytes = 0
        lock = threading.Lock()
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            disable_nagle_algorithm = True

            def log_message(self, *args):
                pass

            def relay(self):
                n = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(n) if n else None
                if self.command == "POST" and "/revisions" in self.path:
                    with lock:
                        outer.pushes += 1
                        outer.push_bytes += n
                if not hasattr(self, "up"):
                    self.up = http.client.HTTPConnection("127.0.0.1", upstream_port, timeout=600)
                skip = ("host", "connection", "content-length")
                headers = {k: v for k, v in self.headers.items() if k.lower() not in skip}
                self.up.request(self.command, self.path, body=body, headers=headers)
                r = self.up.getresponse()
                data = r.read()
                self.send_response(r.status)
                for k, v in r.getheaders():
                    if k.lower() not in ("content-length", "transfer-encoding", "connection", "date", "server"):
                        self.send_header(k, v)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = do_PUT = do_DELETE = relay

        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.httpd.daemon_threads = True
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def close(self):
        self.httpd.shutdown()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def fsync_calls_if_strace_is_installed(cmd, env, tmp):
    if not shutil.which("strace"):
        return None
    out = os.path.join(tmp, "strace.txt")
    Measured(["strace", "-f", "-c", "-o", out, "-e", "trace=fsync,fdatasync", *cmd], env)
    total = 0
    with open(out, encoding="utf-8") as f:
        for line in f:
            parts = line.split()
            if len(parts) >= 5 and parts[-1] in ("fsync", "fdatasync"):
                _percent, _seconds, _usecs_per_call, calls = parts[:4]
                total += int(calls)
    return total


def sync_suite(a):
    res = {}
    n = a.sync_notes
    token = "perf-token-0123456789abcdefghij"
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ)
        for k in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
            env[k] = os.path.join(tmp, k.lower())
        env["HOME"] = tmp
        env["QUIRE_SECRETS_FILE"] = os.path.join(tmp, "secrets.json")
        env["QUIRE_SYNC_PASSPHRASE"] = "perf pass phrase"
        env["QUIRE_SYNC_TOKEN"] = token

        def vault(name):
            path = os.path.join(tmp, name)
            subprocess.run([a.cli, "bench", "vault", path, str(n), "--profile", PROFILE_THE_SYNC_BUDGETS_WERE_SET_ON], check=True, capture_output=True)
            make_files_an_hour_old(path)
            return path

        def once(path):
            return Measured([a.cli, "sync", "once", path], env)

        def join(path, where, create):
            if where[0] == "--folder":
                os.makedirs(where[1], exist_ok=True)
            cmd = [a.cli, "sync", "join", path, *where, "--device", os.path.basename(path)]
            if create:
                cmd += ["--create", "--recovery-key-file", path + ".recovery"]
            os.makedirs(path, exist_ok=True)
            Measured(cmd, env)

        port = free_port()
        server = subprocess.Popen(
            [a.server],
            env={**env, "QUIRE_SYNC_ADDR": f"127.0.0.1:{port}", "QUIRE_SYNC_DB": os.path.join(tmp, "server.sqlite")},
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        counter = None
        try:
            for _ in range(200):
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1):
                        break
                except OSError:
                    time.sleep(0.05)
            counter = None if a.sync_direct else PushCountingProxy(port)
            url = f"http://127.0.0.1:{counter.port if counter else port}"
            first = vault("a")
            join(first, ["--server", url], create=True)
            m = once(first)
            res["first_sync_ms"] = [m.wall_ms]
            if counter:
                res["first_sync_requests"] = [counter.pushes]
                res["first_sync_push_mb"] = [counter.push_bytes / 1e6]
            res["pass_after_first_ms"] = [once(first).wall_ms]
            for _ in range(a.runs):
                m = once(first)
                res.setdefault("idle_wall_ms", []).append(m.wall_ms)
                if m.io is None:
                    raise RuntimeError("bytes read and written need /proc/self/io (Linux, with task I/O accounting)")
                res.setdefault("idle_read_mb", []).append(m.io["rchar"] / 1e6)
                res.setdefault("idle_written_kb", []).append(m.io["wchar"] / 1e3)
                res.setdefault("idle_peak_mb", []).append(m.peak_mb)
            if "join" not in a.sync_without:
                other = os.path.join(tmp, "joined")
                join(other, ["--server", url], create=False)
                m = once(other)
                res["join_ms"] = [m.wall_ms]
                res["join_peak_mb"] = [m.peak_mb]
                shutil.rmtree(other, ignore_errors=True)
                third = os.path.join(tmp, "joined-traced")
                join(third, ["--server", url], create=False)
                f = fsync_calls_if_strace_is_installed([a.cli, "sync", "once", third], env, tmp)
                if f is not None:
                    res["join_fsyncs"] = [f]
                shutil.rmtree(third, ignore_errors=True)
            if "migration" not in a.sync_without:
                made = subprocess.run([a.cli, "bench", "sync-013", first], env=env, check=False, capture_output=True)
                cli_has_bench_hooks = made.returncode == 0
                if cli_has_bench_hooks:
                    res["migration_ms"] = [once(first).wall_ms]
        finally:
            if counter:
                counter.close()
            server.terminate()
            server.wait(timeout=30)
        if "folder" in a.sync_without:
            return res
        shutil.rmtree(first, ignore_errors=True)
        folder = vault("f")
        join(folder, ["--folder", os.path.join(tmp, "sync-folder")], create=True)
        res["folder_first_sync_ms"] = [once(folder).wall_ms]
        shutil.rmtree(os.path.join(tmp, "sync-folder"))
        shutil.rmtree(folder)
        traced = vault("ft")
        join(traced, ["--folder", os.path.join(tmp, "sync-folder-2")], create=True)
        f = fsync_calls_if_strace_is_installed([a.cli, "sync", "once", traced], env, tmp)
        if f is not None:
            res["folder_first_sync_fsyncs"] = [f]
    return res


def sync_report(a, res):
    col = 0 if a.sync_notes <= 10000 else 1
    med = {k: statistics.median(v) for k, v in res.items() if v}
    failed = []
    table = [
        f"| Measure ({a.sync_notes:,} notes) | Budget | Fails above | Median | |",
        "|---|---:|---:|---:|---|",
    ]
    for key, (b10, b50, unit, label) in SYNC_BUDGETS.items():
        enforced = col == 0 and key in SYNC_ENFORCED
        if key not in med:
            table.append(f"| {label} | | | not measured | |")
            if enforced:
                failed.append(f"{label}: not measured")
            continue
        v = med[key]
        budget = (b10, b50)[col]
        verdict = "report only"
        shown = "" if budget is None else f"{budget} {unit}"
        cap = ""
        if key == "first_sync_requests":
            push_bytes = med.get("first_sync_push_mb", 0) * 1e6
            bound = math.ceil(a.sync_notes / NOTES_PER_PUSH) + math.ceil(push_bytes / BYTES_PER_PUSH) + SPARE_REQUESTS
            shown = f"≤ {bound}"
            cap = str(bound)
            verdict = "ok" if v <= bound else "**over**"
            if v > bound:
                failed.append(f"{label}: {v:.0f} (bound {bound})")
        elif enforced and budget is not None:
            limit = budget * MARGIN
            cap = f"{limit:g} {unit}"
            verdict = "ok" if v <= limit else "**over**"
            if v > limit:
                failed.append(f"{label}: {v:.2f} {unit} (fails above {limit:g} {unit})")
        elif budget is not None and v > budget:
            verdict = "over (report only)"
        table.append(f"| {label} | {shown} | {cap} | {v:,.2f} {unit} | {verdict} |")
    return "\n".join(table), failed, med


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--cli", required=True)
    ap.add_argument("--app")
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--app-runs", type=int, default=5)
    ap.add_argument("--suites", default="all")
    ap.add_argument("--json", help="also write the results here")
    ap.add_argument("--server", help="quire-sync-server: adds the sync rows")
    ap.add_argument("--sync-notes", type=int, default=10000)
    ap.add_argument("--sync-direct", action="store_true", help="no counting proxy (no request count)")
    ap.add_argument("--sync-without", default="", help="leave out: join, migration, folder (comma-separated)")
    ap.add_argument("--index-notes", type=int, default=0, help="adds the index startup rows on a vault of this many notes")
    ap.add_argument("--index-profile", default="real", help="`quire-cli bench vault --profile` for the index rows: real or words")
    a = ap.parse_args()

    results = {}

    def add(rows):
        for r in rows:
            results.setdefault((r["suite"], r["metric"]), []).append(float(r["value"]))

    if a.suites != "none":
        add(lines([a.cli, "bench", "--suite", a.suites, "--runs", str(a.runs)]))

    if a.app:
        with tempfile.TemporaryDirectory() as tmp:
            vault = os.path.join(tmp, "vault")
            empty = os.path.join(tmp, "empty")
            os.makedirs(empty)
            subprocess.run([a.cli, "bench", "vault", vault, "10000", "--profile", "words"], check=True, capture_output=True)
            env = dict(os.environ)
            env["XDG_CONFIG_HOME"] = os.path.join(tmp, "config")
            env["XDG_DATA_HOME"] = os.path.join(tmp, "data")
            env["XDG_CACHE_HOME"] = os.path.join(tmp, "cache")
            env["HOME"] = tmp
            env.pop("WAYLAND_DISPLAY", None)

            def startup_rows(folder):
                return lines([a.app, folder], env={**env, "QUIRE_BENCH": "startup"}, timeout=120)

            _warms_the_page_cache = startup_rows(vault)
            empty_runs = []
            for _ in range(a.app_runs):
                add(startup_rows(vault))
                rows = startup_rows(empty)
                empty_runs += [r["value"] for r in rows]
            if empty_runs:
                results[("startup", "empty_first_frame_ms")] = empty_runs
            for _ in range(max(1, a.app_runs // 2 + 1)):
                add(lines([a.app, vault], env={**env, "QUIRE_BENCH": "typing"}, timeout=300))
                add(lines([a.app], env={**env, "QUIRE_BENCH": "canvas"}, timeout=300))

    med = {k: statistics.median(v) for k, v in results.items() if v}
    full = med.get(("startup", "first_frame_ms"))
    empty = med.get(("startup", "empty_first_frame_ms"))
    if full is not None and empty is not None:
        med[("startup", "vault_cost_ms")] = max(0.0, full - empty)

    failed = []
    table = ["| Measure | Budget | Fails above | Median | |", "|---|---:|---:|---:|---|"]
    for key, (budget, label) in BUDGETS.items():
        if key not in med:
            continue
        v = med[key]
        cap = CAPS_WHERE_THE_BUDGET_IS_RELATIVE.get(key)
        limit = budget * MARGIN if budget is not None else cap
        ok = limit is None or v <= limit
        if not ok:
            failed.append(f"{label}: {v:.2f} ms (fails above {limit:.1f} ms)")
        unit = " ms" if key[1].endswith("_ms") else ""
        table.append(
            f"| {label} | {'' if budget is None else f'{budget} ms'} | {'' if limit is None else f'{limit:.1f} ms'} "
            f"| {v:.2f}{unit} | {'ok' if ok else '**over**'} |"
        )
    for key, (budget, label) in EXACT_COUNTS.items():
        if key not in med:
            continue
        v = med[key]
        ok = v <= budget
        if not ok:
            failed.append(f"{label}: {v:.0f} (budget {budget}, exact)")
        table.append(f"| {label} | {budget} | {budget} | {v:.0f} | {'ok' if ok else '**over**'} |")
    missing = [
        BUDGETS[k][1]
        for k in BUDGETS
        if a.suites != "none" and BUDGETS[k][0] is not None and k not in med and (a.app or k[0] not in ("startup", "typing", "canvas"))
    ]
    if a.suites != "none":
        missing += [EXACT_COUNTS[k][1] for k in EXACT_COUNTS if k not in med]
    for m in missing:
        failed.append(f"{m}: not measured")
    report = "\n".join(table)
    print(report)
    sync_table = None
    if a.server:
        try:
            sync_table, sync_failed, sync_med = sync_report(a, sync_suite(a))
        except (RuntimeError, OSError, subprocess.SubprocessError) as e:
            sync_table, sync_failed, sync_med = None, [f"sync rows: {e}"], {}
        failed += sync_failed
        med.update({("sync", k): v for k, v in sync_med.items()})
        if sync_table:
            print()
            print(sync_table)
    index_table = None
    if a.index_notes:
        try:
            index_table, index_failed, index_med = index_report(a, index_suite(a))
            med.update({("index-start", k): v for k, v in index_med.items()})
        except (RuntimeError, OSError, subprocess.SubprocessError, ValueError, KeyError) as e:
            index_table, index_failed = f"The index startup rows could not be measured: {e}", [f"index startup rows: {e}"]
        failed += index_failed
        print()
        print(index_table)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write(f"## Speed budgets (design §9), median, fails above budget x {MARGIN}\n\n{report}\n")
            if sync_table:
                f.write(f'\n## Sync (docs/design/0.14-sync-speed.md §2), median; rows with a "Fails above" fail\n\n{sync_table}\n')
            if index_table:
                f.write(f'\n## Index startup (docs/design/0.14-index-startup.md §2), median; rows with a "Fails above" fail\n\n{index_table}\n')
    if a.json:
        with open(a.json, "w", encoding="utf-8") as f:
            json.dump({f"{k[0]}.{k[1]}": v for k, v in med.items()}, f, indent=2)
    for f in failed:
        print(f"::error::{f}", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
