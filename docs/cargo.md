# Why the Cargo files are as they are

For somebody about to change a version, a feature or a profile. Everything here is [review only] unless tagged. Licences and who may
have network code: `deny.toml`. What Dependabot must leave alone: `docs/dependency-ignores.md`. Short reasons for single lints stand
beside them in the root `Cargo.toml`.

## Workspace
- `fuzz/` is its own workspace (cargo-fuzz, nightly only), so that no `--workspace` command builds it.
- `rust-version` may be older than `rust-toolchain.toml`: the Flatpak is built with the Rust of the SDK extension (1.100.1 for 26.08),
  and a newer minimum stops the release build.
- The crates ship together as the Quire app and are not on crates.io: `publish = false`.
- A dependency that more than one crate uses is listed once in `[workspace.dependencies]`.
- Lints: clippy's `pedantic` and `nursery` groups are on and CI runs with `-D warnings`, so each of them is an error.

## Features
- `typeset` is math, Mermaid diagrams and PDF export (Typst), about 40 MB of the full app. Quire Lite is built without it.
- `voice` records from the microphone (full edition; it links the system's ALSA library on Linux).
- `bench` and `bench-hooks` are for the CI `perf` job and `eval` is for development: never in releases. `weak-kdf` (fast Argon2id) is
  for tests only.
- `quire-ai`: the apps add `client`; the engine sidecar uses the protocol alone. `quire-pdf`: `text` is in both editions, `render` in
  the full one. `quire-sync`: `remote` is S3-compatible storage and WebDAV, `mock-server` runs both inside a test.
- `quire-intel/remote-llm` has the network providers. Nothing connects unless the person configures one.

## Versions that move together
- `hayro`, `hayro-interpret`, `resvg` and `usvg` follow Typst (0.15 links hayro 0.7 and resvg 0.47); `kurbo` follows hayro's `Device` trait.
- `vello_cpu` and `skrifa` (Excalidraw pictures) follow epaint; `arboard` ("Copy as HTML", as egui's clipboard takes only text)
  follows egui-winit.
- `tokenizers` follows candle: 1.0 beside candle-core 0.11 is a second copy, and it pulls in benchmark crates. `rten` follows `ocrs`, which
  takes its `Model`.
- `html5ever` is the tokenizer under `htmd` and `dom_smoothie`, for web capture's guard against costly pages.

## Dependencies that need a word
- `chrono` and `rrule` are test oracles; dates in Quire are `jiff`. `fsrs` is a test oracle too.
- `url` parses links opened outside Quire as the system's opener does. `ammonia` cleans a note's HTML for the web app and published sites.
- `keyring` keeps API keys in the system's keychain, or in a 0600 file where there is none.
- `ureq` in quire-app is the daily check for a newer release, off until the person turns it on.
- `thread-priority` runs background indexing at the lowest priority through a safe interface, as Quire has no `unsafe`.
- `axum` has no default features: `tracing`, `tower-log`, `matched-path` and `original-uri` are unused.
- egui's `monochrome_emoji_fonts` has the icons, the task dates (📅 ⏳) and ▸ ▾ in every edition.

## Windows
- `+crt-static` in `.cargo/config.toml` puts the C runtime into each program. A new Windows has no Visual C++ runtime, and without it
  Quire would not start. [test] `packaging/windows/check-no-runtime-needed.sh`, which the release runs on every program

## Profiles
Measurements: `docs/design/0.10-perf.md`. [test] The CI `perf` job checks the speed budgets with these settings, and
`packaging/check-size.sh` the sizes.
- `panic = "unwind"`: math, diagram and PDF rendering run other people's layout code on whatever was typed. quire-typeset catches its
  panics, so a bad formula shows an error and the app stays open.
- Link-time optimization is `"thin"`, except for the Linux and Windows packages and the Flatpak, which ask for `"fat"`: it makes the
  installed program 12% smaller. The download stays the same size. It is not for macOS, as linking takes over 6 GB of memory and GitHub's
  Mac has 7, nor for everyday release builds, as it is much slower.
- Dependencies are built for size (`"z"`), except those that draw, edit, search, decode, compare, hash, encrypt or run the AI
  engine's inference. Quire's own crates stay at 3, except those that run once for each action.
- quire-app and the desktop are `"s"`: what a frame runs is mostly egui and the editor crates.
- The two binaries repeat `strip = true`: with a `[profile.release.package.X]` that doesn't set it, Cargo (1.97) links with
  `-C strip=debuginfo`, and the symbols were 16 MiB of Lite. [test] `packaging/check-size.sh` fails on an unstripped binary
- `perf` is release without LTO, so it builds in minutes. Release is a little faster, so a budget met here is met there. It keeps
  the symbols of its two binaries for profiling.
- Dependencies have no debug info in development: Typst alone made every test binary about 1 GB.
