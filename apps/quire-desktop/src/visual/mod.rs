// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
mod accessibility;
mod raster;

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::{Event, Pos2, RawInput, Rect, Vec2};
use quire_app::bookmarks::Bookmark;
use quire_app::vault::{NotePath, Vault};
use quire_app::{Command, NoticeLevel, Settings, Theme, Workspace};

use crate::app::QuireApp;
use crate::overlays::Overlay;
use crate::theme;

const WINDOW: Vec2 = Vec2::new(1280.0, 820.0);
const MARK_OF_THE_UNCHECKED_SENTENCE: Pos2 = Pos2::new(962.0, 198.0);
const LINK_IN_ROPE_NOTES: Pos2 = Pos2::new(540.0, 569.0);
const SETTLING_FRAMES: usize = 6;

const CANVAS: &str = r##"{"nodes":[
{"id":"a","type":"text","x":0,"y":0,"width":260,"height":120,"text":"# Rope\nA balanced tree of **text** chunks"},
{"id":"b","type":"file","x":360,"y":-40,"width":300,"height":220,"file":"Rope Notes.md"},
{"id":"c","type":"text","x":0,"y":220,"width":260,"height":90,"color":"4","text":"Piece table"},
{"id":"g","type":"group","x":-40,"y":-60,"width":340,"height":400,"label":"Structures"}],
"edges":[{"id":"e","fromNode":"a","fromSide":"right","toNode":"b","toSide":"left","label":"explained in"}]}"##;

const DRAWING: &str = r##"{"type":"excalidraw","version":2,"source":"quire","elements":[
{"id":"r","type":"rectangle","x":0,"y":0,"width":220,"height":110,"strokeColor":"#1e1e1e","backgroundColor":"#a5d8ff","fillStyle":"solid","strokeWidth":2,"roughness":1,"opacity":100,"seed":7,"angle":0},
{"id":"e","type":"ellipse","x":320,"y":0,"width":160,"height":110,"strokeColor":"#e03131","backgroundColor":"transparent","fillStyle":"solid","strokeWidth":2,"roughness":1,"opacity":100,"seed":8,"angle":0},
{"id":"t","type":"text","x":40,"y":40,"width":140,"height":25,"text":"Hello Quire","fontSize":20,"fontFamily":5,"strokeColor":"#1e1e1e","opacity":100,"seed":9,"angle":0}],
"appState":{"viewBackgroundColor":"#ffffff"},"files":{}}"##;

struct Screen {
    ctx: egui::Context,
    raster: raster::Rasterizer,
    size: Vec2,
    scale: f32,
    frame: usize,
}

impl Screen {
    fn new(size: Vec2, scale: f32, dark: bool) -> Self {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
        theme::refresh_visuals(&ctx);
        ctx.global_style_mut(theme::style);
        ctx.set_pixels_per_point(scale);
        Self { ctx, raster: raster::Rasterizer::default(), size, scale, frame: 0 }
    }

    fn input(&mut self, events: Vec<Event>) -> RawInput {
        self.frame += 1;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.frame as f64 * 0.25),
            events,
            ..Default::default()
        };
        if let Some(viewport) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(self.scale);
        }
        input
    }

    fn pass(&mut self, events: Vec<Event>, mut draw: impl FnMut(&mut egui::Ui)) -> egui::FullOutput {
        let input = self.input(events);
        let mut output = self.ctx.run_ui(input, |ui| draw(ui));
        self.raster.update(std::mem::take(&mut output.textures_delta));
        output
    }

    fn picture(&self, output: egui::FullOutput) -> image::RgbaImage {
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let pixels = self.size * self.scale;
        self.raster.draw(&primitives, [pixels.x as usize, pixels.y as usize], self.scale)
    }
}

fn sample_vault() -> Vault {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sample-vault");
    let mut files = Vec::new();
    collect_files(&root, &root, &mut files);
    files.push(("Map.canvas".to_string(), CANVAS.to_string()));
    files.push(("Sketch.excalidraw".to_string(), DRAWING.to_string()));
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    Vault::in_memory(&files)
}

fn collect_files(root: &Path, dir: &Path, into: &mut Vec<(String, String)>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).expect("the sample vault is there").flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files(root, &path, into);
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            let name = path.strip_prefix(root).expect("below the root").to_string_lossy().replace('\\', "/");
            into.push((name, text));
        }
    }
}

fn sample_workspace(dark: bool) -> Workspace {
    let mut settings = Settings { theme: if dark { Theme::Dark } else { Theme::Light }, ..Settings::default() };
    settings.tour_done = true;
    settings.onboarding.ai_done = true;
    let mut ws = Workspace::new(settings);
    ws.attach_vault(sample_vault());
    ws.index().flush();
    ws
}

struct Window {
    screen: Screen,
    app: QuireApp,
}

impl Window {
    fn open(ws: Workspace, size: Vec2, scale: f32, dark: bool) -> Self {
        let screen = Screen::new(size, scale, dark);
        let app = QuireApp::with_workspace(&screen.ctx, theme::FontSupport { bold: true }, ws);
        Self { screen, app }
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        use eframe::App;
        let Self { screen, app } = self;
        let mut host = eframe::Frame::_new_kittest();
        app.logic(&screen.ctx.clone(), &mut host);
        screen.pass(events, |ui| app.ui(ui, &mut host))
    }

    fn settle(&mut self) -> image::RgbaImage {
        for _ in 0..SETTLING_FRAMES {
            self.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(40));
        }
        let last = self.frame(Vec::new());
        self.screen.picture(last)
    }

    fn run(&mut self, command: Command) {
        self.app.run(command);
    }

    fn open_file(&mut self, path: &str) {
        self.app.open_file(&NotePath::new(path));
    }
}

fn shots_dir() -> Option<PathBuf> {
    std::env::var_os("QUIRE_SHOTS").map(PathBuf::from)
}

fn keep(name: &str, picture: &image::RgbaImage) {
    let Some(dir) = shots_dir() else { return };
    std::fs::create_dir_all(&dir).expect("the folder for pictures can be made");
    picture.save(dir.join(format!("{name}.png"))).expect("the picture is written");
}

type Prepare = fn(&mut Window);

const NOTE_SCENES: &[(&str, &str, Prepare)] = &[
    ("note", "Rope Notes.md", |_| {}),
    ("bookmarks", "Rope Notes.md", |w| {
        for bookmark in [
            Bookmark::Note("Projects/Quire Roadmap.md".into()),
            Bookmark::Heading { note: "Rope Notes.md".into(), heading: "Alternatives".into() },
            Bookmark::Folder("Projects".into()),
            Bookmark::Search("#editors undo".into()),
        ] {
            w.app.workspace().toggle_bookmark(&bookmark);
        }
    }),
    ("link-preview", "Rope Notes.md", |w| {
        w.frame(vec![Event::PointerMoved(LINK_IN_ROPE_NOTES)]);
    }),
    ("unchecked-sentences", "Rope Notes.md", |w| {
        open_a_note_with_unchecked_sentences(w);
    }),
    ("unchecked-sentence-origin", "Rope Notes.md", |w| {
        open_a_note_with_unchecked_sentences(w);
        w.run(Command::NextUncheckedSentence);
        w.run(Command::ShowSentenceOrigin);
    }),
    ("unchecked-sentence-popup", "Rope Notes.md", |w| {
        open_a_note_with_unchecked_sentences(w);
        let press = |pressed| Event::PointerButton {
            pos: MARK_OF_THE_UNCHECKED_SENTENCE,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        w.frame(vec![Event::PointerMoved(MARK_OF_THE_UNCHECKED_SENTENCE)]);
        w.frame(vec![press(true)]);
        w.frame(vec![press(false)]);
    }),
    ("checked-sentence", "Rope Notes.md", |w| {
        open_a_note_with_unchecked_sentences(w);
        w.run(Command::NextUncheckedSentence);
        w.run(Command::CheckSentence);
    }),
    ("false-sentences", "Rope Notes.md", |w| {
        open_a_note_with_false_sentences(w);
    }),
    ("false-sentence-origin", "Rope Notes.md", |w| {
        open_a_note_with_false_sentences(w);
        w.run(Command::NextUncheckedSentence);
        w.run(Command::ShowSentenceOrigin);
    }),
    ("failed-save", "Rope Notes.md", |w| {
        let ws = w.app.workspace();
        ws.notify(NoticeLevel::Error, "Couldn't save “Rope Notes”: the disk is full. Quire keeps trying; your edits stay open meanwhile.");
        ws.notify(NoticeLevel::Info, "Moved “Plan” to Projects");
    }),
    ("welcome-note", "Welcome.md", |_| {}),
    ("roadmap", "Projects/Quire Roadmap.md", |_| {}),
    ("preview", "Rope Notes.md", |w| w.run(Command::TogglePreview)),
    ("palette", "Rope Notes.md", |w| w.run(Command::CommandPalette)),
    ("quick-open", "Rope Notes.md", |w| w.run(Command::QuickOpen)),
    ("home", "Rope Notes.md", |w| w.run(Command::OpenHome)),
    ("settings", "Rope Notes.md", |w| w.run(Command::OpenSettings)),
    ("canvas", "Rope Notes.md", |w| w.open_file("Map.canvas")),
    ("drawing", "Rope Notes.md", |w| w.open_file("Sketch.excalidraw")),
    ("agenda", "Rope Notes.md", |w| w.run(Command::ShowAgenda)),
];

const CAPTURED_PAGE: &str = "Ropes split large texts into small pieces. A rope is always slower than a gap buffer for typing.\n";
const PAGE_BY_THE_PERSON: &str = "# Choosing a text buffer\n\nI want undo that never loses a branch. It must open large files at once.\n\n- Zed and xi both use ropes\n- Emacs uses a gap buffer\n";
const PAGE_AFTER_THE_AGENT: &str = "# Choosing a text buffer\n\nI want undo that never loses a branch. A rope is always slower than a gap buffer for typing. It must open large files at once.\n\n- Zed and xi both use ropes\n- Emacs uses a gap buffer\n\nRopes split large texts into small pieces.\n\nThis makes them a poor choice for short notes.\n";

fn open_a_note_with_unchecked_sentences(w: &mut Window) {
    use quire_app::agent::{Actor, Change, ChangeSet, Via};
    let (captured, note) = (NotePath::new("raw/ropes.md"), NotePath::new("wiki/Text buffers.md"));
    let ws = w.app.workspace();
    let vault = ws.vault().expect("the sample vault is open");
    for (path, text) in [(&captured, CAPTURED_PAGE), (&note, PAGE_BY_THE_PERSON)] {
        vault.storage().write_atomic(path, text).expect("a note in memory");
    }
    let store = ws.agent_store().expect("the vault has one").clone();
    let agent = Actor::agent("mcp:claude-code", "Claude Code", Via::McpStdio, &store.device().id);
    store.gave(&agent, &captured, CAPTURED_PAGE);
    let edit = Change::Edit { path: note.clone(), new_text: PAGE_AFTER_THE_AGENT.into() };
    store.submit(&agent, ChangeSet::one(edit)).expect("agents may write in wiki");
    ws.open_note(&note).expect("the agent made it");
    settle(w);
}

fn settle(w: &mut Window) {
    for _ in 0..SETTLING_FRAMES {
        w.frame(Vec::new());
        std::thread::sleep(Duration::from_millis(40));
    }
}

const PAGE_WITH_A_FALSE_SENTENCE: &str = "# Undo\n\nUndo needs a copy of the whole text for every change. Redo is cheap.\n";
const PAGE_WRITTEN_FROM_IT: &str = "# Plan for undo\n\nWe keep at most ten steps of undo, because each one holds the whole note. The list of steps can be shown as a tree.\n\nUndo needs a copy of the whole text for every change.\n";

fn open_a_note_with_false_sentences(w: &mut Window) {
    use quire_app::agent::{Actor, Change, ChangeSet, SourceRef, Via};
    let (source, note) = (NotePath::new("Undo.md"), NotePath::new("wiki/Undo plan.md"));
    let ws = w.app.workspace();
    ws.vault().expect("the sample vault is open").storage().write_atomic(&source, PAGE_WITH_A_FALSE_SENTENCE).expect("a note in memory");
    let store = ws.agent_store().expect("the vault has one").clone();
    let agent = Actor::agent("mcp:claude-code", "Claude Code", Via::McpStdio, &store.device().id);
    let write = |text: &str, sources| {
        let change = if ws.vault().is_some_and(|vault| vault.exists(&note)) {
            Change::Edit { path: note.clone(), new_text: text.into() }
        } else {
            Change::Create { path: note.clone(), text: text.into() }
        };
        store.submit(&agent, ChangeSet { sources, ..ChangeSet::one(change) }).expect("agents may write in wiki");
    };
    let (rests_on_it, rest) = PAGE_WRITTEN_FROM_IT.split_once(" The list").expect("two sentences");
    let false_words = "Undo needs a copy of the whole text for every change.";
    write(&format!("{rests_on_it}\n"), vec![SourceRef { quote: Some(false_words.into()), ..SourceRef::note(&source) }]);
    write(&format!("{rests_on_it} The list{rest}"), Vec::new());
    let at = PAGE_WITH_A_FALSE_SENTENCE.find(false_words).expect("it is there");
    store
        .mark_false(&source, PAGE_WITH_A_FALSE_SENTENCE, at, Some("Undo shares the parts of the text that stay the same."))
        .expect("marked");
    ws.open_note(&note).expect("the agent made it");
    settle(w);
}

fn note_window(note: &str, prepare: Prepare, scale: f32, dark: bool) -> Window {
    let mut ws = sample_workspace(dark);
    ws.open_note(&NotePath::new(note)).expect("the sample vault has the note");
    let mut window = Window::open(ws, WINDOW, scale, dark);
    window.frame(Vec::new());
    prepare(&mut window);
    window
}

#[test]
fn photograph_every_screen() {
    if shots_dir().is_none() {
        return;
    }
    let wanted = std::env::var("QUIRE_SHOT").unwrap_or_default();
    let scale = std::env::var("QUIRE_SHOT_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|threads| {
        for worker in 0..workers {
            let wanted = wanted.as_str();
            threads.spawn(move || {
                let mine = |position: usize| position % workers == worker;
                for dark in [false, true] {
                    photograph_notes(wanted, scale, dark, mine);
                    photograph_dialogs(wanted, scale, dark, mine);
                    if mine(0) {
                        photograph_the_first_start(wanted, scale, dark);
                    }
                }
            });
        }
    });
}

const fn side(dark: bool) -> &'static str {
    if dark { "dark" } else { "light" }
}

fn photograph_notes(wanted: &str, scale: f32, dark: bool, mine: impl Fn(usize) -> bool) {
    for (position, (name, note, prepare)) in NOTE_SCENES.iter().enumerate() {
        let name = format!("{name}-{}", side(dark));
        if mine(position) && name.contains(wanted) {
            keep(&name, &note_window(note, *prepare, scale, dark).settle());
        }
    }
}

fn photograph_the_first_start(wanted: &str, scale: f32, dark: bool) {
    let name = format!("first-start-{}", side(dark));
    if name.contains(wanted) {
        let settings = Settings { theme: if dark { Theme::Dark } else { Theme::Light }, ..Settings::default() };
        keep(&name, &Window::open(Workspace::new(settings), WINDOW, scale, dark).settle());
    }
}

fn photograph_dialogs(wanted: &str, scale: f32, dark: bool, mine: impl Fn(usize) -> bool) {
    let mut ws = crate::layout_check::workspace_with(false);
    for (position, (name, mut overlay)) in crate::layout_check::overlays(&mut ws).into_iter().enumerate() {
        let slug = name.replace([':', ',', '?', '/', '\''], "").replace(' ', "-");
        let name = format!("dialog-{position:03}-{slug}-{}", side(dark));
        if mine(position) && name.contains(wanted) {
            keep(&name, &dialog(&mut overlay, &mut ws, scale, dark));
        }
    }
}

fn dialog(overlay: &mut Overlay, ws: &mut Workspace, scale: f32, dark: bool) -> image::RgbaImage {
    let palette: &theme::Palette = if dark { &theme::DARK } else { &theme::LIGHT };
    let mut screen = Screen::new(WINDOW, scale, dark);
    let mut last = None;
    for _ in 0..SETTLING_FRAMES {
        last = Some(screen.pass(Vec::new(), |ui| {
            ui.painter().rect_filled(ui.max_rect(), 0.0, palette.bg);
            let _ = crate::overlays::show(ui.ctx(), overlay, ws, palette);
        }));
    }
    screen.picture(last.expect("at least one frame was drawn"))
}
