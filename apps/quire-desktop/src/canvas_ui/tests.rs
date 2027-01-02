// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use egui::Pos2;
use quire_app::workspace::NoticeLevel;
use quire_canvas::geom::Align;
use quire_canvas::{Node, NodeKind};

use super::*;

fn surface_with(ws: &Workspace, path: &str, text: &str) -> CanvasSurface {
    let v = ws.vault().unwrap().clone();
    v.storage().write_atomic(&NotePath::new(path), text).unwrap();
    CanvasSurface::new(&NotePath::new(path))
}

fn frame(ctx: &egui::Context, s: &mut CanvasSurface, ws: &mut Workspace, input: egui::RawInput) {
    let mut out = ctx.run_ui(input, |ui| {
        s.show(ui, ws, &crate::theme::LIGHT);
    });
    out.textures_delta.clear();
}

fn raw() -> egui::RawInput {
    egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))), ..Default::default() }
}

#[test]
fn edits_save_in_canonical_form_and_keep_unknown_keys() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let src = "{\n\t\"nodes\":[\n\t\t{\"id\":\"a\",\"type\":\"text\",\"text\":\"Hi\",\"x\":0,\"y\":0,\"width\":250,\"height\":60,\"styleAttributes\":{\"shape\":\"pill\"}}\n\t],\n\t\"edges\":[]\n}";
    let mut s = surface_with(&ws, "B.canvas", src);
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    frame(&ctx, &mut s, &mut ws, raw());
    assert_eq!(s.canvas.nodes.len(), 1);
    s.save(&mut ws);
    assert_eq!(ws.vault().unwrap().read(&"B.canvas".into()).unwrap(), src);
    s.add_text_card((300.0, 0.0));
    if let Some(Editing::Text { buf, .. }) = &mut s.editing {
        buf.push_str("# New card");
    }
    s.finish_editing();
    s.sel = vec!["a".into()];
    s.set_color(Some("4".into()));
    s.save(&mut ws);
    let saved = ws.vault().unwrap().read(&"B.canvas".into()).unwrap();
    assert_eq!(saved.lines().count(), 5, "{saved}");
    assert!(saved.contains("\"styleAttributes\":{\"shape\":\"pill\"}"), "unknown keys kept: {saved}");
    assert!(saved.contains("# New card"));
    s.step_back();
    assert_eq!(s.canvas.node("a").and_then(|n| n.color.clone()), None, "undo");
    s.step_forward();
    assert_eq!(s.canvas.node("a").and_then(|n| n.color.clone()).as_deref(), Some("4"), "redo");
}

#[test]
fn enter_adds_the_note_typed_and_never_one_that_is_only_near() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[("Break.md", "")]));
    ws.index().flush();
    assert_eq!(menus::note_added_by_enter(&ws, "brea"), Some(NotePath::new("Break.md")));
    assert_eq!(menus::note_added_by_enter(&ws, "bread"), None);
}

#[test]
fn the_pointer_is_a_hand_over_a_link_in_a_card_and_only_there() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let card = "{\"nodes\":[{\"id\":\"a\",\"type\":\"text\",\"text\":\"[the site](https://example.com)\",\"x\":0,\"y\":0,\"width\":250,\"height\":90}],\"edges\":[]}";
    let mut s = surface_with(&ws, "L.canvas", card);
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    let mut cursor_at = |s: &mut CanvasSurface, pointer: Option<Pos2>| {
        let events = pointer.map(egui::Event::PointerMoved).into_iter().collect();
        let mut out = ctx.run_ui(egui::RawInput { events, ..raw() }, |ui| {
            s.show(ui, &mut ws, &crate::theme::LIGHT);
        });
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    };
    for _ in 0..4 {
        cursor_at(&mut s, None);
    }
    let mut around_the_card = (200..600).step_by(8).flat_map(|y| (300..900).step_by(24).map(move |x| Pos2::new(x as f32, y as f32)));
    let over_link = around_the_card.find(|p| cursor_at(&mut s, Some(*p)) == egui::CursorIcon::PointingHand);
    assert!(over_link.is_some(), "nowhere on the card");
    let empty_place = Pos2::new(100.0, 700.0);
    assert_eq!(cursor_at(&mut s, Some(empty_place)), egui::CursorIcon::Default);
}

#[test]
fn copy_paste_group_align_and_outside_changes() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut s = surface_with(&ws, "C.canvas", "");
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    frame(&ctx, &mut s, &mut ws, raw());
    s.paste("first card", (0.0, 0.0));
    s.paste("https://example.com", (300.0, 40.0));
    assert_eq!(s.canvas.nodes[1].node_kind(), NodeKind::Link);
    s.sel = s.canvas.nodes.iter().map(|n| n.id.clone()).collect();
    s.align(Some(Align::Top), None);
    assert_eq!(s.canvas.nodes[0].y, s.canvas.nodes[1].y);
    let copied = s.copy_text().unwrap();
    s.paste(&copied, (0.0, 500.0));
    assert_eq!(s.canvas.nodes.len(), 4);
    assert!(s.canvas.nodes[2].id != s.canvas.nodes[0].id, "pasted cards get new ids");
    s.group_selection();
    assert_eq!(s.canvas.nodes.iter().filter(|n| n.kind == "group").count(), 1);
    s.finish_editing();
    s.save(&mut ws);
    let mut other = quire_canvas::parse(&ws.vault().unwrap().read(&"C.canvas".into()).unwrap()).unwrap();
    other.nodes[0].text = Some("changed elsewhere".into());
    ws.vault().unwrap().storage().write_atomic(&"C.canvas".into(), &quire_canvas::to_canonical(&other)).unwrap();
    ws.features.canvas.disk_changes.insert("C.canvas".into(), 1);
    frame(&ctx, &mut s, &mut ws, raw());
    assert!(s.canvas.nodes.iter().any(|n| n.text.as_deref() == Some("changed elsewhere")));
    let last = s.canvas.nodes.last().unwrap().id.clone();
    s.canvas.node_mut(&last).unwrap().x += 100;
    s.touch();
    let mut other2 = other.clone();
    other2.nodes.retain(|n| n.kind != "group");
    other2.nodes[1].url = Some("https://quire.app".into());
    ws.vault().unwrap().storage().write_atomic(&"C.canvas".into(), &quire_canvas::to_canonical(&other2)).unwrap();
    ws.features.canvas.disk_changes.insert("C.canvas".into(), 2);
    s.absorb(&mut ws);
    assert!(s.canvas.nodes.iter().any(|n| n.url.as_deref() == Some("https://quire.app")), "their change");
    let n = s.canvas.nodes[0].id.clone();
    s.canvas.node_mut(&n).unwrap().x += 5;
    s.touch();
    let odd = "{\"nodes\":[{\"id\":\"z\",\"type\":\"text\",\"x\":\"left\"}],\"edges\":[]}";
    ws.vault().unwrap().storage().write_atomic(&"C.canvas".into(), odd).unwrap();
    ws.features.canvas.disk_changes.insert("C.canvas".into(), 3);
    s.absorb(&mut ws);
    s.save(&mut ws);
    assert_eq!(ws.vault().unwrap().storage().read(&"C (changed elsewhere).canvas".into()).unwrap(), odd);
}

#[test]
fn drawing_makes_a_sketch_card_and_an_svg() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut s = surface_with(&ws, "Board.canvas", "");
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    frame(&ctx, &mut s, &mut ws, raw());
    s.mode = Mode::Ink(InkTool::Draw(quire_canvas::ink::Tool::Pen));
    let mut d = s.begin_ink(&ws, InkTool::Draw(quire_canvas::ink::Tool::Pen), (100.0, 100.0), 0.5);
    if let Some(Drag::Ink { gesture, .. }) = &mut d {
        for i in 0..30 {
            gesture.push((i as f32 * 3.0, (i as f32 * 0.3).sin() * 20.0), 0.5);
        }
    }
    s.drag = d;
    s.end_drag();
    let n = s.canvas.nodes.last().unwrap().clone();
    assert!(CanvasSurface::is_sketch(&n));
    assert!(n.width > 60 && n.height > 20, "{n:?}");
    s.save(&mut ws);
    let svg = ws.vault().unwrap().read(&NotePath::new("attachments/Board-ink-1.svg")).unwrap();
    assert!(svg.contains("data-quire-tool=\"pen\""), "{svg}");
    let saved = ws.vault().unwrap().read(&"Board.canvas".into()).unwrap();
    assert!(saved.contains("\"file\":\"attachments/Board-ink-1.svg\""));
}

const TWO: &str = "{\n\t\"nodes\":[\n\t\t{\"id\":\"a\",\"type\":\"text\",\"text\":\"A\",\"x\":0,\"y\":0,\"width\":250,\"height\":60},\n\t\t{\"id\":\"b\",\"type\":\"text\",\"text\":\"B\",\"x\":300,\"y\":0,\"width\":250,\"height\":60}\n\t],\n\t\"edges\":[]\n}";

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("quire-canvas-save-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shown(ws: &mut Workspace, path: &str, text: &str) -> CanvasSurface {
    let mut s = surface_with(ws, path, text);
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    frame(&ctx, &mut s, ws, raw());
    s
}

#[test]
fn a_failed_save_keeps_the_edits_and_tells_the_person() {
    let dir = TempDir::new();
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::open_local(dir.path()).unwrap());
    let mut s = shown(&mut ws, "F.canvas", TWO);
    s.canvas.node_mut("a").unwrap().x += 40;
    s.touch();
    std::fs::remove_file(dir.path().join("F.canvas")).unwrap();
    std::fs::create_dir_all(dir.path().join("F.canvas")).unwrap();
    s.save(&mut ws);
    assert!(s.dirty, "the edit is still waiting to be saved");
    assert!(s.has_unsaved());
    assert!(ws.notices(Duration::from_mins(1)).any(|n| n.level == NoticeLevel::Error && n.text.contains("F.canvas")), "the person is told");
    let told = ws.notices(Duration::from_mins(1)).count();
    s.save(&mut ws);
    assert_eq!(ws.notices(Duration::from_mins(1)).count(), told, "told once, not on every try");
    std::fs::remove_dir(dir.path().join("F.canvas")).unwrap();
    std::fs::write(dir.path().join("F.canvas"), TWO).unwrap();
    s.save(&mut ws);
    assert!(!s.dirty && !s.save_failed);
    assert!(std::fs::read_to_string(dir.path().join("F.canvas")).unwrap().contains("\"x\":40"));
}

#[test]
fn a_save_never_overwrites_a_change_made_elsewhere() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut s = shown(&mut ws, "G.canvas", TWO);
    s.canvas.node_mut("a").unwrap().x += 40;
    s.touch();
    let theirs = TWO.replace("\"text\":\"B\"", "\"text\":\"B (theirs)\"");
    ws.vault().unwrap().storage().write_atomic(&"G.canvas".into(), &theirs).unwrap();
    s.save(&mut ws);
    let on_disk = ws.vault().unwrap().read(&"G.canvas".into()).unwrap();
    assert_eq!(on_disk, theirs, "the checked write refused");
    assert!(s.dirty, "our edit is kept");
    assert_eq!(s.canvas.node("b").unwrap().text.as_deref(), Some("B (theirs)"), "their change is taken in");
    s.save(&mut ws);
    let on_disk = ws.vault().unwrap().read(&"G.canvas".into()).unwrap();
    assert!(on_disk.contains("B (theirs)") && on_disk.contains("\"x\":40"), "both kept: {on_disk}");
    ws.flush_history();
    let versions = ws.vault().unwrap().history(&"G.canvas".into());
    let vault = ws.vault().unwrap();
    assert!(versions.iter().any(|v| vault.read_snapshot(v).is_ok_and(|t| t == theirs)), "their version is in history");
}

#[test]
fn edits_are_saved_when_the_tab_is_hidden_or_closed() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut s = shown(&mut ws, "H.canvas", TWO);
    s.canvas.node_mut("a").unwrap().x += 7;
    s.touch();
    <CanvasSurface as Surface>::tick(&mut s, &mut ws);
    assert!(!s.dirty);
    assert!(ws.vault().unwrap().read(&"H.canvas".into()).unwrap().contains("\"x\":7"));
    ws.flush_history();
    assert!(!ws.vault().unwrap().history(&"H.canvas".into()).is_empty(), "a version was kept");
    s.canvas.node_mut("a").unwrap().x += 5;
    s.touch();
    <CanvasSurface as Surface>::close(&mut s, &mut ws);
    assert!(!s.has_unsaved());
    assert!(ws.vault().unwrap().read(&"H.canvas".into()).unwrap().contains("\"x\":12"));
}

fn edit_a(s: &mut CanvasSurface, by: i64) {
    s.canvas.node_mut("a").unwrap().x += by;
    s.touch();
}

#[test]
fn a_canvas_saves_into_its_own_vault_after_a_vault_switch() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let vault_a = ws.vault().unwrap().clone();
    let mut s = shown(&mut ws, "Board.canvas", TWO);
    edit_a(&mut s, 33);
    ws.attach_vault(Vault::in_memory(&[("Other.md", "# Other\n")]));
    <CanvasSurface as Surface>::close(&mut s, &mut ws);
    assert!(!s.has_unsaved());
    assert!(vault_a.read(&"Board.canvas".into()).unwrap().contains("\"x\":33"), "saved in the vault it came from");
    assert!(!ws.vault().unwrap().exists(&"Board.canvas".into()), "nothing was written into the other vault");
}

#[test]
fn unsaved_canvases_are_listed_after_a_failed_close() {
    let dir = TempDir::new();
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::open_local(dir.path()).unwrap());
    let mut s = shown(&mut ws, "Q.canvas", TWO);
    edit_a(&mut s, 5);
    std::fs::remove_file(dir.path().join("Q.canvas")).unwrap();
    std::fs::create_dir_all(dir.path().join("Q.canvas")).unwrap();
    let mut surfaces = crate::surfaces::Surfaces::default();
    surfaces.open(Box::new(s));
    surfaces.close_all(&mut ws);
    assert_eq!(surfaces.unsaved_titles(), vec!["Q.canvas".to_string()]);
    assert!(ws.notices(Duration::from_mins(1)).any(|n| n.text.contains("quitting asks you first")));
}

#[test]
fn an_unreadable_outside_change_leaves_the_edits_visible_and_saveable() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut s = shown(&mut ws, "U.canvas", TWO);
    edit_a(&mut s, 9);
    let odd = "{\"nodes\":[{\"id\":\"z\",\"type\":\"text\",\"x\":\"left\"}],\"edges\":[]}";
    ws.vault().unwrap().write(&"U.canvas".into(), odd).unwrap();
    s.absorb(&mut ws);
    assert!(s.error.is_none(), "the edits are not hidden behind the error page");
    assert!(s.version_without_copy.is_none(), "their version was kept in a copy");
    assert!(ws.vault().unwrap().exists(&"U (changed elsewhere).canvas".into()));
    s.save(&mut ws);
    assert!(!s.has_unsaved());
    assert!(ws.vault().unwrap().read(&"U.canvas".into()).unwrap().contains("\"x\":9"));
    let mut t = shown(&mut ws, "V.canvas", TWO);
    t.sketches.insert("s.svg".into(), SketchEntry { sketch: Sketch::default(), disk_text: String::new(), disk_gen: 0, dirty: true });
    ws.vault().unwrap().write(&"V.canvas".into(), odd).unwrap();
    t.absorb(&mut ws);
    assert!(t.error.is_none() && t.has_unsaved());
    let mut u = shown(&mut ws, "W.canvas", TWO);
    ws.vault().unwrap().write(&"W.canvas".into(), odd).unwrap();
    u.absorb(&mut ws);
    assert!(u.error.is_some());
    ws.vault().unwrap().write(&"W.canvas".into(), TWO).unwrap();
    u.absorb(&mut ws);
    assert!(u.error.is_none(), "cleared once the file parses");
}

#[test]
fn a_conflict_without_a_copy_does_not_save_over_their_version() {
    let dir = TempDir::new();
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::open_local(dir.path()).unwrap());
    let mut s = shown(&mut ws, "M.canvas", TWO);
    std::fs::write(dir.path().join("M (changed elsewhere).canvas"), "taken").unwrap();
    for n in 2..1000 {
        std::fs::write(dir.path().join(format!("M (changed elsewhere {n}).canvas")), "taken").unwrap();
    }
    s.canvas.node_mut("a").unwrap().text = Some("ours".into());
    s.touch();
    let theirs = TWO.replace("\"text\":\"A\"", "\"text\":\"theirs\"");
    std::fs::write(dir.path().join("M.canvas"), &theirs).unwrap();
    s.absorb(&mut ws);
    assert!(s.version_without_copy.is_some(), "held until a copy can be written");
    assert!(ws.notices(Duration::from_mins(1)).any(|n| n.text.contains("couldn't write a copy")), "the notice says what is true");
    s.save(&mut ws);
    assert_eq!(std::fs::read_to_string(dir.path().join("M.canvas")).unwrap(), theirs, "theirs is not saved over");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("M (changed elsewhere 7).canvas")).unwrap(),
        "taken",
        "no existing file is overwritten"
    );
    ws.flush_history();
    let vault = ws.vault().unwrap();
    assert!(vault.history(&"M.canvas".into()).iter().any(|v| vault.read_snapshot(v).is_ok_and(|t| t == theirs)), "theirs is in history");
    std::fs::remove_file(dir.path().join("M (changed elsewhere 7).canvas")).unwrap();
    s.save(&mut ws);
    assert!(s.version_without_copy.is_none() && !s.dirty);
    assert_eq!(std::fs::read_to_string(dir.path().join("M (changed elsewhere 7).canvas")).unwrap(), theirs);
    assert!(std::fs::read_to_string(dir.path().join("M.canvas")).unwrap().contains("ours"));
}

#[test]
fn the_last_resort_write_puts_back_a_deleted_canvas() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut s = shown(&mut ws, "D.canvas", TWO);
    edit_a(&mut s, 3);
    ws.vault().unwrap().storage().remove(&"D.canvas".into()).unwrap();
    s.save_last_resort();
    assert!(ws.vault().unwrap().read(&"D.canvas".into()).unwrap().contains("\"x\":3"));
}

#[test]
fn a_stuck_canvas_can_be_saved_as_a_copy() {
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut s = shown(&mut ws, "C1.canvas", TWO);
    edit_a(&mut s, 11);
    <CanvasSurface as Surface>::save_copy_as(&mut s, &mut ws, &"C1 (copy).canvas".into()).unwrap();
    assert!(ws.vault().unwrap().read(&"C1 (copy).canvas".into()).unwrap().contains("\"x\":11"));
    assert!(<CanvasSurface as Surface>::save_copy_as(&mut s, &mut ws, &"C1 (copy).canvas".into()).is_err());
    <CanvasSurface as Surface>::discard(&mut s);
    assert!(!s.has_unsaved());
}

#[test]
fn text_cards_are_laid_out_once_by_the_preview_renderer() {
    fn texts(s: &egui::Shape, out: &mut String) {
        match s {
            egui::Shape::Text(t) => out.push_str(&t.galley.job.text),
            egui::Shape::Vec(v) => v.iter().for_each(|x| texts(x, out)),
            _ => {}
        }
    }
    let mut ws = Workspace::new(quire_app::Settings::default());
    ws.attach_vault(Vault::in_memory(&[]));
    let mut c = Canvas::default();
    let mut n = Node::new("t".to_string(), NodeKind::Text, 0, 0, 320, 220);
    n.text = Some("# Plan\n> [!tip] Ship it\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] done [[Rope Notes]]".into());
    c.nodes.push(n);
    let mut s = surface_with(&ws, "Card.canvas", &quire_canvas::to_canonical(&c));
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    frame(&ctx, &mut s, &mut ws, raw());
    frame(&ctx, &mut s, &mut ws, raw());
    let (_, shapes) = s.galleys.get("t").cloned().expect("the card was drawn");
    let mut all = String::new();
    shapes.shapes.iter().for_each(|x| texts(x, &mut all));
    for want in ["Plan", "Ship it", "a", "2", "done", "Rope Notes"] {
        assert!(all.contains(want), "{want:?} in {all:?}");
    }
    assert!(!all.contains("[[") && !all.contains("> [!tip]"), "rendered, not source: {all:?}");
    s.offset += Vec2::new(40.0, 10.0);
    frame(&ctx, &mut s, &mut ws, raw());
    assert!(Arc::ptr_eq(&shapes, &s.galleys["t"].1));
}

#[test]
fn a_thousand_cards_draw_quickly() {
    let mut times = bench_thousand_cards();
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    eprintln!("1,000-card canvas: median {median:.1} ms a frame, worst {:.1} ms (dev build)", times[times.len() - 1]);
    assert!(median < 120.0, "median {median:.1} ms");
}
