# AGENTS.md: quire-web

The web app of `quire-cli serve`: read and lightly edit a vault in a browser, on the same port as MCP over HTTP.
Server-rendered pages, everything embedded in the binary. Depends on: quire-base, quire-app, quire-agent, quire-mcp.
Design: `docs/design/0.10-serve.md` §2. The `typeset` feature (full edition) draws math and Mermaid as SVG; without it they
show as their source.

## Requests (`lib.rs`, `pages.rs`)
- Assets and the sign-in page are open; everything else needs a session. [test] `everything_but_assets_needs_sign_in`
- `Host` must be this server's: the defence against DNS rebinding. [test] `host_must_be_this_server`
- A request that changes something needs our `Origin` (a missing one is refused: every current browser sends it) and the
  session's CSRF token. [test] `forms_need_the_csrf_token_and_this_origin`
- The sign-in form has no session yet, so it uses a double-submit cookie. [test] `signing_in_sets_a_strict_session_cookie`
- A post without a session is answered without reading its body, and a declared length over the limit is refused before
  waiting, so a stranger cannot make the server hold more than `MAX_LOGIN_FORM`. [test] `bodies_are_not_read_before_sign_in`
- After sign-in only a path on this server is followed. `safe_next` refuses control characters and white space because
  browsers drop a tab or newline: `/\t/evil.example` reads as `//evil.example`. [test] `signing_in_sets_a_strict_session_cookie`
- Redirects are `303 See Other`, so a reload never posts again. [review only]

## What a page may do
- Every response is `no-store` (notes stay out of browser and proxy caches) and not framed, with a policy that allows only
  this server's scripts, styles and images: HTML in a note can come from captured pages or agents. Assets alone are
  cached for good, under a URL with their fingerprint. [test] `everything_but_assets_needs_sign_in`
- All text from a note or a path goes through `html::esc`. [test] `a_hostile_note_cannot_run_scripts_in_the_web_app`
- A vault file never runs as a page of this site: all but PDFs, whose browser viewer fails in one, get a sandbox policy.
  [test] `hidden_folders_dotfiles_symlinks_and_dotdot_dont_exist_for_the_web`
- `app.js` is an extra: without it only quick open, lazy folders, live preview, folding callouts, the theme and menu buttons
  and code colours are missing. [review only]

## Sign-in (`auth.rs`)
- The passphrase is kept as an Argon2id PHC hash in `<config>/serve/login.toml`, readable only by its owner.
  [test] `passphrases_are_hashed_and_checked`
- A session is a 256-bit random token in an HttpOnly, SameSite=Strict cookie (`Secure` and `__Host-` when the public URL is
  https). The server keeps only its SHA-256, in memory, so a restart signs everyone out.
- Sessions end when idle, at an absolute age, or when the passphrase changes; over `MAX_SESSIONS` the oldest goes.
  [test] `sessions_end_when_idle_too_old_or_the_passphrase_changes`
- Tokens are compared with `same_in_constant_time`. [review only]
- The limit on wrong guesses is for everyone, not per address: behind a reverse proxy every visitor has the proxy's address.
- A try counts as wrong, under the lock, before it is checked, so parallel guesses gain nothing. Every `Ok` from
  `Limiter::begin` needs one `end`; `Try` does it on drop, even after a panic.
  [test] `a_parallel_burst_of_guesses_is_counted_and_capped`, `a_parallel_burst_of_guesses_gets_no_extra_tries`
- At most `MAX_VERIFYING` checks run at once, because each Argon2 check takes 19 MiB.
- Only the browser that started connecting an app can finish it: it holds the request's secret.
  [test] `mcp_shares_the_port_and_oauth_is_approved_in_the_web_app`

## What may be shown (`paths.rs`)
- Every path from a request goes through `Guard::check`: canonical, no `..`, no dot folder, not hidden by `[web] hide` or
  `--hide` (any letter case), and the same again for where a symlink leads. All refusals answer "not found".
  [test] `hidden_folders_dotfiles_symlinks_and_dotdot_dont_exist_for_the_web`
- `Guard::listed` does no disk access, for lists; it does not see where a symlink leads, so search uses `check` too.
- Locked folders, `.qenc` files and key files are always hidden: `serve` holds no keys.
  [test] `locked_folders_dont_exist_for_the_web`
- `check_folder` checks a file inside the folder, so one set of rules serves both.
- Hidden notes decide nothing a reader can see, not even whether the Hierarchy link shows.
  [test] `hidden_hierarchy_and_trail_off_leave_no_trace`, `typed_links_never_leak_hidden_notes`
- Search leaves hidden notes out before it takes the best ones. Its word statistics are the whole index's, because the
  visitor is the vault's owner. [test] `hidden_notes_take_no_places_in_web_search`
- Agent zones limit agents, not this app. [test] `private_zones_stay_hidden_from_agents_on_the_shared_port`
- The hierarchy page's cache key is the index version read under the index lock: a batch may land after the first look.

## Saving (`edit.rs`)
- Never a silent overwrite. The version check and the write are one step (`Vault::write_if`), because sync, MCP and agents
  write through the same storage in this process. After `ATTEMPTS` the person decides.
  [test] `concurrent_edits_merge_or_offer_a_copy_never_overwrite`
- A note deleted meanwhile is a conflict, unless the editor started without one.
- The replaced version is snapshotted too: synced and outside edits are not always in history yet. Browsers send CRLF, the
  editor works in LF, and the note keeps its own line endings.
  [test] `web_edits_are_atomic_and_kept_in_history_with_who_made_them`
- A copy's name is taken in the same step as its write. [test] `copies_saved_at_once_never_share_a_name`
- Read-only mode stops agents' writes as well. [test] `read_only_mode_changes_nothing`
