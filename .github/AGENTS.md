# AGENTS.md: .github

The workflows, Dependabot, and the reasons behind the small config files at the root. Step names say what a step does; this
file says why, for somebody about to change one. Everything here is [review only] unless tagged.
Releasing step by step: `RELEASING.md`. Design notes: `docs/design/0.14-health-ci.md`, `0.13.2-pipe.md`, `0.13-pack.md`.

## All workflows
- Job ids, job names and workflow names are an interface: branch protection, `packaging/check-ci-green.sh` (`CI`, `CodeQL`) and
  the docs use them. Step names are free.
- Actions are pinned by SHA with the version after it, which Dependabot and zizmor read. Permissions start at none or read, and
  each job adds what it needs. [test] zizmor in the `workflows` job (offline; run `actionlint` by hand)
- Build caches are saved on main only: saving takes minutes, and seven jobs' caches overflow the repository's 10 GB, which
  evicts main's and leaves every run cold.
- A job that builds the workspace builds candle for the AI engine, so a cold cache needs 10 minutes or more: keep the long timeouts.
- Nothing opens an issue when a weekly run fails; GitHub reports it like any failed workflow.

## ci.yml
- Main runs everything, as the release guard needs those runs. A pull request runs what its diff reaches
  (`packaging/affected-crates.py`). Skip with a job-level `if:`, never `paths-ignore`: a skipped job counts as passed, while a
  required check that never starts stays pending.
- Branch protection should require `ci-result`, not `test (<os>)`: a skipped matrix job reports one check named `test`.
- `changelog` warns by the owner's decision; removing `continue-on-error` makes it block. `ACTOR` is the pull request's author,
  which a re-run or somebody's push to a Dependabot branch does not change.
- Debug info is line tables only: panics still name file and line, and binaries and caches are much smaller.
- `QUIRE_SYNC_REAL_SERVERS: skip` here and in the release's dry run: the test fails in CI when it is unset, and `real-servers.yml` runs it.
- `SYNC_SEEDS` is 30 on macOS and Windows, where four 150-seed tests took 60 to 152 seconds each. Linux keeps 150.
- `test` has an ARM64 Linux leg so a release is not the first time the code runs there. It also runs when only packaging
  changed, for the engine-pin script.
- Doctests run only for crates with a library: `cargo test --doc -p` on an app alone fails with "no library targets found".
- `test-features` is apart from `test` because each feature set rebuilds part of the tree, one after another in one job.
- `perf` builds `[profile.perf]`, release without LTO, so that it builds in minutes.
- `packaging` checks the release's files on every change, so that a mistake does not wait for a release. `flatpak-builder` exits 0
  on a manifest it can't read, so the step looks for its warning. `makensis` changes into the script's folder, so its path is absolute.

## release.yml and tag-release.yml
- A tag is used once, so all that can be known before it exists is checked in `tag-guard`, which has no write token.
  `check_only` stops there. A tag pushed by hand works too, but skips those checks.
- A tag made with the workflow token triggers nothing, so `tag` starts Release itself.
- Only a 404 means that a tag is free; a 5xx, a rate limit or a missing permission is an error.
- `tag-guard` reads `REQUIRE_MODEL_PINS` and `MODELS_ALLOWED_UNPINNED` out of `release.yml` with `grep` and `sed`: keep each on
  one line, indented by two spaces. The list names the models that ship unavailable (embedders, language and voice models);
  an unpinned model is never downloaded, so dry runs need no pins.
- `preflight` is fast and everything waits for it. `check` runs beside the builds to save about 20 minutes, and `assemble` and
  `publish` need it. On a tag it proves that CI passed on the commit; a dry run had no guard, so it runs the tests.
- A dry run does everything except attest and `publish`. Upload to a draft and publish last: a published release can't be changed.
- Restore no build caches, so that a poisoned one can't reach a shipped binary. Slower is fine.
- `engine` is first because each app embeds the SHA-256 of the engine it may download. Hash it from stdin: `sha256sum` marks or
  escapes some file names. On macOS each thin engine is checked against its pin before `lipo`; joining and signing change the
  bytes, so `package.sh` signs the universal engine and builds both slices with that file's hash.
- Linux builds natively on 22.04, the oldest runner, for glibc 2.35. The sync server is x86_64 only.
- In `bash -e` steps, `! grep` does not fail the step, and `grep -q` closing a pipe early does (pipefail): use `if grep ...; then
  exit 1; fi`, and list into a file first.
- macOS must not list document types until the open-file event is handled (`docs/design/0.13-pack.md` §3).
- `flatpak` needs namespaces that the runner's AppArmor refuses, so it is the one privileged container, and it runs a third-party
  action and every crate's build script. It holds no token that can write or sign: `flatpak-attest` attests on a plain runner.
- The Flatpak image runs by digest; `builder-image.ref` only finds it. To record a new one, read "Resolved" in a run of
  `flatpak-image`, check that flathub-infra/actions-images built that tag, and commit it to `packaging/flatpak/builder-image.digest`.
- The image's own flatpak installation is in read-only layers, and updating its runtime there fails with "Invalid cross-device
  link": hence the copy and `FLATPAK_SYSTEM_DIR`.
- Flathub's linter is not a gate: it reports the home folder access and the bundled engine until a submission is prepared.
- `assemble` and `publish` take every `quire-*` artifact, so an artifact that is not a release file (engine pins, the crate list)
  must not have that prefix. [test] `packaging/release-files.sh` refuses any file that `packaging/release-files.txt` lacks
- Required reviewers on the `release` environment approve each release. Signing secrets are optional (`RELEASING.md`).

## Weekly workflows
- `audit`: CI's `deny` sees a new advisory only on the next push. What lifts each ignore: `docs/dependency-ignores.md`.
- `fuzz`: libFuzzer needs nightly, so it says `+nightly` and leaves the pinned toolchain alone. New finds go to the first
  directory given, the cached corpus; `fuzz/regressions/` is in git.
- `mutants`: advisory on pull requests, and only for crates with fast tests. Require it once it has run clean for two weeks (the
  owner's call). Weekly it runs `quire-markdown`'s 4,000 or so mutants in 16 shards, one at a time under an 8 GiB address-space
  limit (`ulimit` counts KiB), so that a mutant that allocates in a loop fails its test, not the runner. Exit 2 is missed mutants.
- `proptest`: 50,000 cases, CI runs 256. Copy a failing case's line from the log into `tests/props.proptest-regressions`, fix the
  bug and commit both.
- `ratchet`: its own clippy configuration keeps the main one and `lint` as they are. Only library and binary targets, so no test
  code counts. Lower a baseline in `packaging/ratchet.toml` after removing uses; a rule at 0 moves into `clippy.toml`.
- `real-servers`: moto is pinned because 5.2.6 judged S3 requests by operation name, not IAM action, and refused the documented
  policy. Try newer versions in a local venv before changing a pin. A real cloud bucket needs the owner's secrets
  (`docs/sync-backends.md`).
- `qwen35-record`: a record, not a gate; the memory rows only report, and speed is never judged. Copy the numbers into
  `docs/formats/model-catalog.md`, and review and commit the reference record with its pin. The reference machine is the 4-core
  `ubuntu-latest` of a public repository (a private one has 2). The bf16 reference needs 10 GB for 4B and 24 GB for 9B, more than
  that runner has. URLs must name a 40-hex commit, as a branch could change under the record.

## Dependabot and the config files
- `dependabot.yml`: heavy families get their own group, so that one breaking change doesn't hold up the small updates; the limit of 10
  leaves room beside them (security updates have their own). `vello*` and `skrifa` follow epaint. CodeQL's `init` and `analyze` must
  run one version. `tokenizers` 1 waits for candle, or the AI engine has two copies. Other ignores: `docs/dependency-ignores.md`.
  A pip bump is done in `packaging/flatpak/pin-requirements.py`, which writes the hashes.
- `.config/nextest.toml`: no retries, as a retry hides a flaky test; a hung test ends at 5 minutes, not with the job.
- `.cargo/mutants.toml`: skips what is not logic: fixtures, `Debug` and `Display` text, and `deep_yaml`, which only checks stack
  depth and is slow. The `wikilink_at` mutant changes nothing: `\n` and the `]` of `]]` are never the same byte.
- `clippy.toml`: the only one, as a crate's own would replace it, not add to it (rust-clippy #7353). Each `reason` is printed under
  the error, so it says what to use. `".."` in `doc-valid-idents` keeps clippy's defaults. Exceptions: `docs/design/0.14-health-base.md`.
- `deny.toml`: every allowed licence must be compatible with AGPL-3.0-or-later. `wrappers` are the only direct parents allowed.
- `_typos.toml`: skips text that is not prose (word stems, key sequences, fuzz bytes, other languages) and misspellings on purpose.
  `ket` and `braket` are LaTeX, `arange` is candle's, `flate` is the crate `flate2`, `fo` and `ba` are Whisper's language codes.
- `rust-toolchain.toml` may be newer than `rust-version` in `Cargo.toml`, which the Flatpak SDK holds down (`RELEASING.md`).
