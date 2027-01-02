# quire-desktop: decisions the code can't show

Read the section for the area you change. Each line is one decision, tagged by what holds it, as in `AGENTS.md`.

## Layout and drawing
- An egui `Area` or `Modal` is laid out in the rect it measured last frame, so a vertical separator, a scroll area that does not shrink or `available_size()` makes the dialog grow on every repaint (Version history crept off the screen). [test] `layout_check`
- `available`, a hover's `tip` and an Inbox kind's `handles` in `registry.rs` run every frame: keep them cheap. Inbox buttons return an `InboxAct` because drawing borrows the item. [review only]
- The Files, Tags and Tasks lists are rebuilt only when the index version changes, rows off screen only take space (10,000-note vaults), and Insights waits for a pause in typing. [review only]
- Toolbar icons use only glyphs the bundled fonts have; the word-goal tick falls back to words when a theme's font lacks it. [review only]
- Fonts: the full edition takes its faces from `quire-typeset`, so they are in the app once; Lite gzips them and unpacks on a thread before the window opens. [test] `bundled_gzip_faces_match_the_fonts`
- The first frame is drawn before the vault is read (`open_vault_deferred`). [test] CI `perf` job

## Starting (`main.rs`)
- `DESKTOP_FILE_ID` is the Wayland app id and the X11 class. The desktop matches it to the installed `io.github.bhanunexus.Quire.desktop` (.deb, AppImage, Flatpak) for the icon, the name and grouping; macOS and Windows ignore it. [review only]
- Lite's fonts are gzipped and are unpacked while the window opens; without that thread the first frame unpacks them. [review only]
- macOS takes the icon from the bundle's `.icns`, not from `window_icon`. [review only]

## Keys and the clipboard
- egui-winit turns Ctrl+V into a paste and drops the key (and sends nothing when the clipboard is empty), so that is switched off and `app::clipboard_keys` decides: Vim Normal and Visual keep the key. [test] `ctrl_v_reaches_vim_even_with_an_empty_clipboard`
- egui quits on Ctrl+Q (`Options::quit_shortcuts`): off while Vim has the keys on Windows and Linux; Cmd+Q always quits. [review only]
- Windows sends AltGr as Ctrl+Alt, so a typed character wins over a shortcut. [test] `altgr_text_wins_over_ctrl_alt_shortcuts`
- An Alt shortcut's own character can arrive a frame late, after Alt is up, so text is dropped for two frames. [review only]
- egui ignores extra Shift and Alt when it matches a shortcut: try the most specific ones first. [review only]
- On Linux a copied HTML clipboard lasts only as long as its `Clipboard` object, so the app keeps it. [review only]
- A floating toolbar button takes the keyboard when pressed, so the bar is held until release; the Enter or Space that pressed a button is removed so the note does not get it. [review only]
- Vim: Insert mode is the editor's own typing (only Escape goes to Vim), one insert session is one undo step, and no input method runs outside Insert. [test] `vim_keys_edit_the_note`

## Data safety
- `Surface`: `close` writes; if `unsaved` is still true the tab stays; `discard` must stop every later write, including on drop; `tick` autosaves hidden tabs; of two tabs on one file the shown one stays. [review only]
- Quit: surfaces write once more, then locked notes, canvases, drawings and notes still unsaved are asked about; drawings are written while history and sync can still hear of it. [review only]
- A mistyped path in "Open a vault" never becomes a new empty vault: a missing folder is made only when asked, in a parent that exists. [test] `a_folder_is_made_only_in_a_parent_that_exists_and_from_a_full_path`
- Dialogs holding typed text, and a capture draft, do not give way to quick capture (`yields_to_capture`). [review only]
- Editor edits are `quire-text` `Transaction`s, so undo, autosave and indexing always see them; extra cursors are dropped when something else edits the note. [review only]

## Sync and security
- Approving held deletes names the exact set by id; a set that changed since it was shown is refused. [review only]
- Sync setup and device removal run in the workspace, so closing Settings never loses the result or the recovery key; secrets typed in the form are cleared after setup. [review only]
- Pictures from a locked folder are decrypted to memory only and dropped after locking. [review only]

## Editor view
- Only visible lines are laid out (`HeightIndex`), and every edit refreshes the geometry, so later events in the same frame hit the right line. [review only]
- Scroll offsets are keyed by note path: tab ids restart each run and egui keeps offsets between runs. [review only]
- A hidden marker drawn as something else keeps its width, so text does not jump; a figure being edited shows only its source, so nothing renders per key press. [review only]
- The caret blinks only while the window has focus, so an app in the background stops repainting. [review only]
- AccessKit's word starts are `u8`: a `TextRun` holds at most 255 characters. Runs are source text, visible lines only, and only with a screen reader attached. [test] `long_lines_are_cut_into_pieces_that_fit_accesskit`, `the_tree_has_the_visible_lines_and_the_selection`

## Errors
- A capture shortcut the system refuses (Wayland) is reported in Settings, not in a notice at each start. [review only]

## Canvas and drawing editors (`canvas_ui/`, `drawing_edit/`): saving
- A save goes only over the text last read or written; a change that landed meanwhile is merged, kept in history or asked about. [test] `a_save_never_overwrites_a_change_made_elsewhere`, `a_change_elsewhere_is_never_written_over`
- A canvas that can't be merged puts the other version in a copy beside it first; while no copy can be written (`version_without_copy`), ours is not saved over it. [test] `a_conflict_without_a_copy_does_not_save_over_their_version`
- Both save into the vault they were opened from, not the one open now. [test] `a_canvas_saves_into_its_own_vault_after_a_vault_switch`, `a_drawing_saves_into_its_own_vault_after_a_vault_switch`
- Opening, looking or closing writes nothing, and unchanged content keeps another app's formatting. [test] `opening_and_closing_without_an_edit_writes_nothing`, `edits_save_in_canonical_form_and_keep_unknown_keys`
- `Surface::close` saves through the workspace (history version, sync hears of it); the write in `Drop` has neither and is the last resort. [test] `closing_a_drawing_keeps_a_history_version`, `the_last_resort_write_puts_back_a_deleted_canvas`
- A drawing that can't be read but is there (folder locked, passing read error) is left alone, never treated as deleted. [review only]
- A folder about to lock waits for its drawings: `report_unsaved` flags unsaved edits, conflicts included, and writes at once on `save_now`, as a locked folder can't be written. [test] `a_folder_locking_inside_the_autosave_window_keeps_the_last_edits`, `a_conflicted_drawing_with_edits_holds_its_folder_unlocked`

## Pictures and links
- A picture's size is read from its header and checked before it is decoded (a tiny PNG can claim 16000×8000), then scaled to the GPU's largest texture. [test] `a_picture_claiming_a_huge_size_is_refused_before_decoding_and_a_big_one_is_scaled`
- A shown picture is held once, as its texture (`picture_textures.rs`): the file's bytes and the decoded copy are dropped after the upload, and above 128 MB the pictures off screen go, keeping their size so nothing moves while they load again. Animations keep their frames, and `.svg` sketches, drawn again at each size, stay with egui's own loader. [test] `a_picture_on_the_gpu_is_not_kept_decoded_as_well`, `pictures_not_shown_lately_make_room_and_keep_their_place`
- A vault file a drawing embeds passes `quire_app::drawings::embedded_file_at`: a picture, inside the vault even through symlinks, never in a hidden folder. A drawing outside the vault embeds no files. [review only]
- Pictures of locked folders live only in egui's memory (`bytes://quire-locked/`), and `locked_media::sweep` forgets them each frame once the folder locks. Nothing decrypted is written to disk. [test] `pictures_of_locked_folders_are_forgotten_when_they_lock`
- Every request to open a link passes `links_out::filter`: only web and mail addresses go out, in parsed form; Quire's own folders go through `open_own_path`, allowed for one frame. [test] `only_web_mail_and_own_links_reach_the_system`

## Privacy and agents
- The MCP server over HTTP gets the vault `without_keys`: a folder unlocked in the app stays locked for its clients. It shares the workspace's index; each client searches through its own view. [review only]
- Nothing from a locked folder's note, the selection included, goes to the agent panel's model; the context passes the same policy check as every agent path. [review only]
- With AI off for the vault, no model, external agent or transcription runs (`secure_state::ai_off`). [review only]
- An agent's reason for a change is shown as plain text, never interpreted (P8). [review only]
- Approving a policy or instructions change approves exactly the file shown (its hash); if it changed since, it is refused. [review only]
- A suggestion settled by another device says which one and can be reopened here; that device's name is what it says of itself. [review only]
- The microphone is open only between Record and Stop, Discard or closing. Closing saves the recording; only Discard drops it. [review only]
- Passphrases in `LockDialog` are wiped on drop; copies in egui's text buffers may remain (`docs/design/0.11-secure.md`). [review only]

## egui and operating system quirks
- "Undo an agent's changes" saves the open notes first, before planning and before applying: it works from the files. [review only]
- A dialog or popup that takes a plain key also removes its `Event::Text`, or the letter lands in a text box (`/` on Home, 1–4 in flashcards). [review only]
- The UI font has no ▸ or ▾: fold arrows are painted (`agenda_ui::disclosure`). [review only]
- Start a drag from `press_origin`, not from where egui noticed it. [review only]
- egui_commonmark tables measure themselves on a first pass: don't cache a card picture while `will_discard()` or math is pending. [test] `text_cards_are_laid_out_once_by_the_preview_renderer`
- Find in the PDF asks for focus two frames running: the note's own find bar asks in the same frame. [review only]
- Quick capture: Cmd+Shift+Space on macOS, as Ctrl+Option+Space switches input sources; on Linux it needs X11. When it can't be registered, Settings says why. [review only]
- Renderers and dictionary loading run inside `catch_unwind` on their own threads: one bad formula, PDF or dictionary must not stop the rest. [review only]
- `remind_ui` checks the system job once per vault: it runs `systemctl` or `crontab`. [review only]
- `QUIRE_BENCH=startup|typing|canvas` (feature `bench`) prints JSON lines in milliseconds; typing takes `QUIRE_BENCH_NOTE` and waits at most a minute for indexing. [review only]
