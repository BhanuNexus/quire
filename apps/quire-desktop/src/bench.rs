// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::OnceLock;
use std::time::Instant;

static STARTED: OnceLock<Instant> = OnceLock::new();

pub(crate) fn mark_start() {
    let _ = STARTED.get_or_init(Instant::now);
}

const KEYSTROKES: usize = 400;
const WARMUP_FRAMES: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Startup,
    Typing,
}

#[derive(Debug)]
pub(crate) struct Run {
    kind: Kind,
    frames: u32,
    input_at: Option<Instant>,
    once_indexed: Vec<f64>,
    while_indexing: Vec<f64>,
    vault_is_indexing: bool,
    note_opened: bool,
    started: Instant,
}

const LONGEST_INDEXING_WAIT: std::time::Duration = std::time::Duration::from_mins(1);

#[expect(clippy::print_stdout, reason = "the CI perf job reads the measurements from stdout")]
pub(crate) fn print(suite: &str, metric: &str, value: f64) {
    println!("{{\"suite\": \"{suite}\", \"metric\": \"{metric}\", \"value\": {value:.3}}}");
}

#[expect(clippy::disallowed_methods, clippy::exit, reason = "a timing run ends once it has measured, with nothing open to save")]
fn end_run() -> ! {
    std::process::exit(0)
}

pub(crate) fn percentile(v: &[f64], p: usize) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v[(v.len() * p / 100).min(v.len() - 1)]
}

impl Run {
    pub(crate) fn from_env() -> Option<Self> {
        let kind = match std::env::var("QUIRE_BENCH").ok()?.as_str() {
            "startup" => Kind::Startup,
            "typing" => Kind::Typing,
            _ => return None,
        };
        Some(Self {
            kind,
            frames: 0,
            input_at: None,
            once_indexed: Vec::with_capacity(KEYSTROKES),
            while_indexing: Vec::new(),
            vault_is_indexing: false,
            note_opened: false,
            started: Instant::now(),
        })
    }

    pub(crate) fn note_to_open(&mut self) -> Option<String> {
        if self.kind != Kind::Typing || self.note_opened || self.frames < 2 {
            return None;
        }
        self.note_opened = true;
        Some(std::env::var("QUIRE_BENCH_NOTE").unwrap_or_else(|_| "Big.md".into()))
    }

    pub(crate) fn input(&mut self, raw: &mut egui::RawInput, indexed: bool) {
        self.frames += 1;
        match self.kind {
            Kind::Startup if self.frames == 2 => {
                let ms = STARTED.get().map_or(f64::NAN, |t| t.elapsed().as_secs_f64() * 1000.0);
                print("startup", "first_frame_ms", ms);
                end_run();
            }
            Kind::Typing if self.frames > WARMUP_FRAMES => {
                let n = self.frames - WARMUP_FRAMES;
                let text = if n.is_multiple_of(9) { " " } else { "x" };
                raw.events.push(egui::Event::Text(text.into()));
                self.input_at = Some(Instant::now());
                self.vault_is_indexing = !indexed && self.started.elapsed() < LONGEST_INDEXING_WAIT;
            }
            _ => {}
        }
    }

    pub(crate) fn frame_done(&mut self, ctx: &egui::Context) {
        ctx.request_repaint();
        if let Some(t) = self.input_at.take() {
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            if self.vault_is_indexing { self.while_indexing.push(ms) } else { self.once_indexed.push(ms) }
        }
        if self.once_indexed.len() >= KEYSTROKES {
            let mut v = std::mem::take(&mut self.once_indexed);
            v.sort_by(f64::total_cmp);
            let mut while_indexing = std::mem::take(&mut self.while_indexing);
            if !while_indexing.is_empty() {
                while_indexing.sort_by(f64::total_cmp);
                print("typing", "indexing_p50_ms", percentile(&while_indexing, 50));
            }
            print("typing", "p50_ms", percentile(&v, 50));
            print("typing", "p95_ms", percentile(&v, 95));
            print("typing", "p99_ms", percentile(&v, 99));
            end_run();
        }
    }
}

pub(crate) fn headless() -> bool {
    if std::env::var("QUIRE_BENCH").ok().as_deref() != Some("canvas") {
        return false;
    }
    let mut times = crate::canvas_ui::bench_thousand_cards();
    times.sort_by(f64::total_cmp);
    print("canvas", "frame_p50_ms", percentile(&times, 50));
    print("canvas", "frame_max_ms", times.last().copied().unwrap_or(f64::NAN));
    true
}
