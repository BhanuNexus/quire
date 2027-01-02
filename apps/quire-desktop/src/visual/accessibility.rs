// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeSet;

use egui::accesskit::{Action, Live, Node, Role};

use super::{NOTE_SCENES, SETTLING_FRAMES, Screen, WINDOW, note_window};
use crate::theme;

const ROLES_THAT_SAY_NOTHING_CAN_BE_PRESSED: &[Role] = &[Role::Label, Role::Unknown, Role::GenericContainer, Role::Image];

const CODE_BLOCKS_DRAWN_BY_THE_MARKDOWN_LIBRARY: (&str, Role) = ("preview", Role::MultilineTextInput);

fn trouble(node: &Node) -> Option<String> {
    let named_elsewhere = !node.labelled_by().is_empty();
    if !node.supports_action(Action::Click) || node.role() == Role::ScrollBar || named_elsewhere {
        return None;
    }
    let words_shown = node.value().filter(|_| node.role() == Role::Label);
    let name = node.label().or_else(|| node.placeholder()).or(words_shown).unwrap_or_default().trim();
    let place = node.bounds().map_or_default(|b| format!("{:.0}x{:.0} at {:.0},{:.0}", b.width(), b.height(), b.x0, b.y0));
    if name.is_empty() {
        Some(format!("a {:?} without a name, {place}", node.role()))
    } else if ROLES_THAT_SAY_NOTHING_CAN_BE_PRESSED.contains(&node.role()) {
        Some(format!("“{name}” can be pressed but is announced as {:?}", node.role()))
    } else {
        None
    }
}

fn troubles(screen: &str, output: egui::FullOutput, into: &mut BTreeSet<String>) {
    let tree = output.platform_output.accesskit_update.expect("a screen reader is attached");
    let ours = tree.nodes.iter().filter(|(_, node)| (screen, node.role()) != CODE_BLOCKS_DRAWN_BY_THE_MARKDOWN_LIBRARY);
    into.extend(ours.filter_map(|(_, node)| trouble(node)).map(|found| format!("{screen}: {found}")));
}

#[test]
fn an_error_is_read_out_and_goes_when_it_is_dismissed() {
    let (_, note, show_notices) = NOTE_SCENES.iter().find(|(name, ..)| *name == "failed-save").expect("the scene is there");
    let mut window = note_window(note, *show_notices, 1.0, false);
    window.screen.ctx.enable_accesskit();
    let mut nodes_after = |events| {
        let output = window.frame(events);
        output.platform_output.accesskit_update.expect("a screen reader is attached").nodes
    };
    nodes_after(Vec::new());
    let nodes = nodes_after(Vec::new());
    let words = |node: &Node| node.value().or_else(|| node.label()).unwrap_or_default().to_string();
    assert!(nodes.iter().any(|(_, n)| n.live() == Some(Live::Assertive) && words(n).starts_with("Couldn't save")));
    let bounds = nodes.iter().find(|(_, n)| words(n) == "Dismiss").and_then(|(_, n)| n.bounds()).expect("an error can be dismissed");
    let at = egui::pos2(f64::midpoint(bounds.x0, bounds.x1) as f32, f64::midpoint(bounds.y0, bounds.y1) as f32);
    let press =
        |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    nodes_after(vec![egui::Event::PointerMoved(at)]);
    nodes_after(vec![press(true)]);
    nodes_after(vec![press(false)]);
    assert!(!nodes_after(Vec::new()).iter().any(|(_, n)| words(n).starts_with("Couldn't save")));
}

#[test]
fn everything_that_can_be_pressed_says_what_it_is() {
    let mut found = BTreeSet::new();
    for (name, note, prepare) in NOTE_SCENES {
        let mut window = note_window(note, *prepare, 1.0, false);
        window.screen.ctx.enable_accesskit();
        for _ in 0..SETTLING_FRAMES {
            window.frame(Vec::new());
        }
        troubles(name, window.frame(Vec::new()), &mut found);
    }
    let mut ws = crate::layout_check::workspace_with(false);
    for (name, mut overlay) in crate::layout_check::overlays(&mut ws) {
        let mut screen = Screen::new(WINDOW, 1.0, false);
        screen.ctx.enable_accesskit();
        let mut last = None;
        for _ in 0..SETTLING_FRAMES {
            last = Some(screen.pass(Vec::new(), |ui| {
                let _ = crate::overlays::show(ui.ctx(), &mut overlay, &mut ws, &theme::LIGHT);
            }));
        }
        troubles(name, last.expect("at least one frame was drawn"), &mut found);
    }
    assert!(found.is_empty(), "{} controls:\n{}", found.len(), found.into_iter().collect::<Vec<_>>().join("\n"));
}
