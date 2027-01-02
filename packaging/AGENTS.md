# AGENTS.md: packaging

The scripts that build, check and release Quire, and the checks CI runs. `<script> --help` says how to call one (the
`test-*` files take no arguments); this file says why, for somebody about to change one. Everything here is [review only] unless tagged.
Workflows: `.github/AGENTS.md`. Release steps and the file set: `RELEASING.md`. Platforms and the Flatpak: `docs/design/0.13-pack.md`.

## All scripts
- CI, the release, the docs and `tools/xtask/src/gate.rs` call these files by name: keep names, options and exit codes.
- `cargo xtask gate scripts` runs every `test-*` file here. `windows/quire.nsi` and `macos/Info.plist` keep their comments.
- Text lists (`release-files.txt`, `ci-also-required.txt`) take one name per line; `#` starts a comment and blank lines are skipped.

## Packages (linux, macos, windows)
- Both editions are one program over the same files and settings, under one name, bundle id and install place, so that
  installing either replaces the other. The `.deb`s are `quire` and `quire-lite`, which conflict with and replace each other.
- No released package but the Flatpak carries the AI engine: both editions download it when on-device AI is turned on, which needs
  a download for its models anyway. It was a quarter of the full edition. `install.sh` and the Windows installer remove one that
  an older version left. Flathub allows no downloaded programs, so the Flatpak builds it in.
- `ENGINE_BIN` still bundles one beside `quire`, for a package that has to work without a network. Sign it before hashing it, and
  never again: the app is built with the SHA-256 of the file as shipped
  (`crates/quire-ai/engine.bundled.sha256`) and checks it before every start. So macOS signs inner files, then the bundle,
  without `--deep`. The scripts delete that pin when they exit, or a later development build would embed it.
- On Linux and macOS `quire-cli` is a link to `quire`, which is the command line when started by that name: the two programs
  shared nearly all their code, and packing it twice doubled the download. Windows has two, as an executable there is either a
  window or a console program. [test] `apps/quire-desktop/tests/one_program.rs`
- Compression is set as strong as it goes, as a package is packed once and downloaded often. The sync server stays `.tar.gz`.
- Linux archives are reproducible: fixed order, owner and times. `--icf=all` is for x86_64 alone, as only `rust-lld` has it
  (`docs/design/0.13-pack.md` §1); it is safe because Rust promises no unique function addresses.
- The `.deb` lists windowing and GL libraries by hand: they are loaded at run time, so the binary links only libc, and ALSA in
  the full edition for voice notes.
- `quire.desktop`: `%u` is one file or a `quire://` link; a file manager starts one Quire for each file chosen. Listing `.md`
  offers Quire and never makes it the default, so nothing writes `mimeapps.list` (`docs/design/0.13-pack.md` §3).
- macOS: a file for each chip, as a universal app carries all code twice and was twice the download. The Intel one also runs on
  Apple chips, through Rosetta.
- macOS: without a signing identity the app is ad-hoc signed; elsewhere than on the Mac that built it, Gatekeeper warns.
  `hdiutil create` fails with "Resource busy" on CI while Spotlight or XProtect holds the folder, hence the retries.
- Windows: `LICENSE.txt` gets CRLF so that Notepad and the licence page show its lines. `makensis` changes into the
  script's folder and wants native paths, hence the absolute paths and `cygpath`.
- AppImage tools: change a version with the checksums of both architectures.

## Sizes (`check-size.sh`)
- MiB of the stripped binary, rounded up. The budgets were last raised after 0.14.0: its release build measured 75 (full) and
  47 (Lite), and the library update after it (egui 0.38, aws-lc-rs TLS in ureq) added about 3. Measure a release build before changing one.
- A symbol table means that a `[profile.release.package]` override lost `strip = true` (16 MiB of Lite in 0.10.1;
  `docs/design/0.10-perf.md` §2).

## Engine pins, checksums and the file set
- `unpack-engine.sh` hashes from stdin and compares only the 64 hex digits, in lower case: GNU `sha256sum` starts the line with
  `\` when a file name has a backslash (Windows runners; 0.10.1's failed release), Git Bash may add `*`, and pin files may
  have CRLF or upper case. [test] `packaging/test-unpack-engine.sh`, which CI also runs on macOS and Windows
- `release-files.txt` is the only list of what is published, besides `SHA256SUMS`; change it with the package. Its engine rows are
  the targets of `release.yml`'s matrix. [test] `packaging/test-release-files.sh`
- `SHA256SUMS` is written outside the folder and moved in: a redirect into the folder can create it before the names are
  listed, and then it lists itself with the hash of an empty file, as 0.13.1's does.

## CI checks
- `check-ci-green.sh`: which runs decide is in `RELEASING.md`. The latest check-run of a name counts, and one with no start time
  counts as the latest, so that a queued re-run isn't hidden by an older success. `skipped` passes: `dco` runs only on pull requests.
- `check-comment-labels.sh`: the labels come from the 0.9 hand-off, no rule for today's work. It can't tell if a section exists.
- `check-design-notes.sh`: paths of one machine or of a scan folder are refused because an agent can't open them.
- `affected-crates.py` finds files that a crate reads outside its folder by scanning its sources, line by line: `include*!`
  counts for the crate and its dependents, a literal with `..` beside `CARGO_MANIFEST_DIR` for the crate alone (test fixtures).
- `check-layering.py`: a `PLANNED` crate may be in the table before it exists; a `TEMPORARY_EDGES` edge breaks the rule and is on
  its way out. Both are left out of the "Depends on" comparison; remove an entry when it has served. `FEATURE_ALLOW`:
  `quire-assistant` picks `quire-ai`'s HTTP client until it gets one another way; `net` is `quire-base`'s client builder, and
  `deny.toml` decides who may have network code. chrono may stay as a test oracle (`docs/design/0.14-jiff.md`).
- `ratchet.toml`: raising a number is a decision the pull request must defend. The counts are of non-test code; `Instant::now` is
  not a wall clock. `ratchet/clippy.toml` and `RULES` in `ratchet.py` name the same paths. [test] `packaging/test-ratchet.py`

## Speed budgets (`perf-check.py`)
- A budget of `None` only reports. `MARGIN` is for noisy shared runners; counts are exact and have none. Startup's design budget is
  relative (0.8 plus 20 ms), so an absolute cap guards the whole. Search and `ask` with 10% of notes denied are an agent's case.
- A listing makes 3 storage calls for each folder (a key file, an unlocking file, is it a symlink) and reads the policy file
  twice; `links` adds the note it names and `vault_info` the zones' folders (`docs/design/0.14-agent-tools.md` G4).
- Sync and index budgets are for 10,000 notes, which CI runs, and 50,000, which only report. Where CI's median on main was
  over the design budget (12 runs, November 2026), the 10,000 column is that median. A `sync once` is 380 ms, not the design's 150, as it
  includes starting the process, opening the state and asking the server.
- A row whose slowest run comes near its limit reports instead of failing: the first sync (one sample a run; 4,170 to 7,294 ms) and
  cold keyword search (slowest 2,605 ms). Warm keyword search, writing the cache and its size fail since January 2027: CI's slowest
  of five runs was 394 ms, 666 ms and 38.4 MB, well inside. Cold-start memory is over its budget and reports.
- The sync rows use the 18-word vault (`words`) they were set on. Files are made an hour old, as one written within 2 s of a
  scan is hashed again by the next. The migration row needs a CLI built with `bench-hooks`.
- `REAPER` measures in a process of its own, as the proxy's threads also read and write. It reads its own `/proc/self/io`, to which
  the kernel adds a child's counts when it is reaped; reading the exited child's gave nothing on CI's runners.

## Models
- A hash doesn't say what is in a file, so a third-party language model needs a passing reference check. Qwen's own means
  that `repo` and every file URL name `Qwen`, as the URL is what is downloaded. [test] `packaging/test-pin-models.py`
- `pin-models.py` checks the thresholds itself and doesn't trust the record's `passed` (`docs/design/0.14-local-ai.md` §3.3).
  `ENGINE_COMPUTE_VERSION` changes only when the engine's numbers do, not with a release.
- `check-model-reference.py` runs the text decoder alone: a full forward would hold 4,096 x 248,320 logits. It encodes the cut text
  again, as decoding and encoding can change the last ids.

## Flatpak
- What each permission is for, and Flathub: `flatpak/README.md`. The runtime's `rust-stable` extension must be at least the
  workspace's `rust-version`: 26.08 has 1.100.1. The engine is built first because the app embeds its hash.
- The crate generator is pinned by commit and hash, and its Python packages install with `--require-hashes` and binaries only, so a
  tampered file or an unlisted dependency stops the install. `python -I` imports nothing from the current folder.
- `pin-requirements.py`: `PINS` is the two packages the generator imports and what they need, for Python 3.11 and newer
  (multidict 7.2 dropped 3.10). Every file of a version is listed, so that any Python or CPU works.
