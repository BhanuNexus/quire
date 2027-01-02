// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};

use crossbeam_channel::{Receiver, Sender};
use egui::{ColorImage, TextureOptions, Vec2};
use resvg::{tiny_skia, usvg};

use super::{Job, Out, Picture};

struct Done {
    key: u64,
    result: Result<(ColorImage, Vec2, f32), String>,
}

struct Entry {
    out: Out,
    bytes: usize,
    used: u64,
}

pub(crate) struct Typesetter {
    ctx: egui::Context,
    cache: HashMap<u64, Entry>,
    zoomed: HashMap<u64, Entry>,
    zoomed_bytes: usize,
    clock: u64,
    bytes: usize,
    jobs: Sender<(u64, Job, f32)>,
    done: Receiver<Done>,
}

const DIAGRAM_PIXELS_PER_POINT: f32 = 1.5;
const LARGEST_SIDE: f32 = 4096.0;
const MOST_PICTURES: usize = 600;
const MOST_TEXTURE_BYTES: usize = 256 * 1024 * 1024;
const MOST_ZOOMED_PICTURES: usize = 6;
const MOST_ZOOMED_TEXTURE_BYTES: usize = 160 * 1024 * 1024;

pub(crate) fn zoom_bucket(factor: f32) -> Option<f32> {
    const STEPS: [f32; 6] = [2.0, 3.0, 4.0, 6.0, 8.0, 12.0];
    if !factor.is_finite() || factor <= DIAGRAM_PIXELS_PER_POINT {
        return None;
    }
    Some(STEPS.iter().copied().find(|s| *s >= factor).unwrap_or(STEPS[STEPS.len() - 1]))
}

fn fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    Arc::clone(DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for bytes in [
            quire_typeset::fonts::INTER_REGULAR,
            quire_typeset::fonts::INTER_SEMIBOLD,
            quire_typeset::fonts::INTER_ITALIC,
            quire_typeset::fonts::JETBRAINS_MONO_NL,
            quire_typeset::fonts::STIX_TWO_MATH,
        ] {
            db.load_font_source(usvg::fontdb::Source::Binary(Arc::new(bytes)));
        }
        db.set_sans_serif_family("Inter");
        db.set_monospace_family("JetBrains Mono NL");
        Arc::new(db)
    }))
}

fn rasterize(svg: &str, scale: f32) -> Result<(ColorImage, Vec2), String> {
    let opt = usvg::Options { fontdb: fontdb(), font_family: "Inter".into(), ..usvg::Options::default() };
    let tree = usvg::Tree::from_str(svg, &opt).map_err(|e| format!("couldn't read the picture: {e}"))?;
    let size = tree.size();
    let (w, h) = (size.width().max(1.0), size.height().max(1.0));
    let scale = scale.min(LARGEST_SIDE / w).min(LARGEST_SIDE / h);
    let (pw, ph) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
    let mut pixmap = tiny_skia::Pixmap::new(pw.max(1), ph.max(1)).ok_or("picture too large")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let image = ColorImage::from_rgba_premultiplied([pw.max(1) as usize, ph.max(1) as usize], pixmap.data());
    Ok((image, Vec2::new(w, h)))
}

fn run(job: &Job, scale: f32) -> Result<(ColorImage, Vec2, f32), String> {
    match job {
        Job::Math { latex, display, size, color } => {
            let style = quire_typeset::MathStyle { size_pt: *size as f32, color: *color };
            let r = quire_typeset::math_svg(latex, *display, &style).map_err(|e| e.to_string())?;
            let (img, _) = rasterize(&r.svg, scale)?;
            Ok((img, Vec2::new(r.width_pt, r.height_pt), r.baseline_pt))
        }
        Job::Diagram { source, dark } => {
            let svg = quire_typeset::diagram_svg(source, *dark).map_err(|e| e.to_string())?;
            let (img, size) = rasterize(&svg, scale)?;
            Ok((img, size, size.y))
        }
    }
}

impl Typesetter {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        let (jobs, job_rx) = crossbeam_channel::unbounded::<(u64, Job, f32)>();
        let (done_tx, done) = crossbeam_channel::unbounded();
        let wake = ctx.clone();
        std::thread::Builder::new()
            .name("quire-typeset".into())
            .spawn(move || {
                for (key, job, scale) in job_rx {
                    let result = catch_unwind(AssertUnwindSafe(|| run(&job, scale)))
                        .unwrap_or_else(|_| Err("the renderer failed on this input".into()));
                    if done_tx.send(Done { key, result }).is_err() {
                        return;
                    }
                    wake.request_repaint();
                }
            })
            .expect("spawn the typesetting thread");
        Self { ctx: ctx.clone(), cache: HashMap::new(), zoomed: HashMap::new(), zoomed_bytes: 0, clock: 0, bytes: 0, jobs, done }
    }

    pub(crate) fn poll(&mut self) {
        while let Ok(d) = self.done.try_recv() {
            let (out, bytes) = match d.result {
                Ok((image, size, baseline)) => {
                    let bytes = image.width() * image.height() * 4;
                    let texture = self.ctx.load_texture(format!("quire-typeset-{}", d.key), image, TextureOptions::LINEAR);
                    (Out::Ready(Picture { texture, size, baseline }), bytes)
                }
                Err(e) => (Out::Failed(e), 0),
            };
            if let Some(e) = self.cache.get_mut(&d.key) {
                self.bytes = self.bytes - e.bytes + bytes;
                e.out = out;
                e.bytes = bytes;
            } else if let Some(e) = self.zoomed.get_mut(&d.key) {
                self.zoomed_bytes = self.zoomed_bytes - e.bytes + bytes;
                e.out = out;
                e.bytes = bytes;
            }
        }
        self.evict();
        self.evict_zoomed();
    }

    fn evict_zoomed(&mut self) {
        while self.zoomed.len() > MOST_ZOOMED_PICTURES || self.zoomed_bytes > MOST_ZOOMED_TEXTURE_BYTES {
            let oldest = self.zoomed.iter().filter(|(_, e)| !matches!(e.out, Out::Pending)).min_by_key(|(_, e)| e.used).map(|(k, _)| *k);
            let Some(k) = oldest else { break };
            if let Some(e) = self.zoomed.remove(&k) {
                self.zoomed_bytes -= e.bytes;
            }
        }
    }

    pub(crate) fn get_zoomed(&mut self, job: &Job, bucket: f32) -> Out {
        let scale = self.ctx.pixels_per_point().max(1.0) * bucket;
        let key = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            ("zoomed", job).hash(&mut h);
            scale.to_bits().hash(&mut h);
            h.finish()
        };
        self.clock += 1;
        if let Some(e) = self.zoomed.get_mut(&key) {
            e.used = self.clock;
            return e.out.clone();
        }
        self.zoomed.insert(key, Entry { out: Out::Pending, bytes: 0, used: self.clock });
        let _ = self.jobs.send((key, job.clone(), scale));
        Out::Pending
    }

    fn evict(&mut self) {
        if self.cache.len() <= MOST_PICTURES && self.bytes <= MOST_TEXTURE_BYTES {
            return;
        }
        let mut done: Vec<(u64, u64)> =
            self.cache.iter().filter(|(_, e)| !matches!(e.out, Out::Pending)).map(|(k, e)| (e.used, *k)).collect();
        done.sort_unstable();
        for (_, k) in done {
            if self.cache.len() <= MOST_PICTURES * 3 / 4 && self.bytes <= MOST_TEXTURE_BYTES * 3 / 4 {
                break;
            }
            if let Some(e) = self.cache.remove(&k) {
                self.bytes -= e.bytes;
            }
        }
    }

    pub(crate) fn get(&mut self, job: &Job) -> Out {
        let scale = self.ctx.pixels_per_point().max(1.0) * if matches!(job, Job::Math { .. }) { 1.0 } else { DIAGRAM_PIXELS_PER_POINT };
        let key = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            job.hash(&mut h);
            scale.to_bits().hash(&mut h);
            h.finish()
        };
        self.clock += 1;
        if let Some(e) = self.cache.get_mut(&key) {
            e.used = self.clock;
            return e.out.clone();
        }
        self.cache.insert(key, Entry { out: Out::Pending, bytes: 0, used: self.clock });
        let _ = self.jobs.send((key, job.clone(), scale));
        Out::Pending
    }
}

fn shared() -> &'static std::sync::Mutex<Option<Typesetter>> {
    static SHARED: OnceLock<std::sync::Mutex<Option<Typesetter>>> = OnceLock::new();
    SHARED.get_or_init(|| std::sync::Mutex::new(None))
}

pub(crate) fn request(ctx: &egui::Context, job: &Job) -> Out {
    let mut slot = shared().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = slot.get_or_insert_with(|| Typesetter::new(ctx));
    t.poll();
    t.get(job)
}

pub(crate) fn request_zoomed(ctx: &egui::Context, job: &Job, bucket: f32) -> Out {
    let mut slot = shared().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = slot.get_or_insert_with(|| Typesetter::new(ctx));
    t.poll();
    t.get_zoomed(job, bucket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typeset_ui::{Job, Out};

    #[test]
    fn the_cache_forgets_the_least_recently_used() {
        let ctx = egui::Context::default();
        let mut t = Typesetter::new(&ctx);
        let job = |i: usize| Job::Math { latex: format!("x_{{{i}}}"), display: false, size: 14, color: [0, 0, 0, 255] };
        for i in 0..MOST_PICTURES + 50 {
            let _ = t.get(&job(i));
        }
        let start = std::time::Instant::now();
        while t.cache.values().any(|e| matches!(e.out, Out::Pending)) {
            t.poll();
            assert!(start.elapsed().as_secs() < 120, "rendering took too long");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        t.poll();
        let _ = t.get(&job(MOST_PICTURES + 49));
        t.evict();
        assert!(t.cache.len() <= MOST_PICTURES, "{}", t.cache.len());
        assert_eq!(t.cache.values().map(|e| e.bytes).sum::<usize>(), t.bytes);
        assert!(!matches!(t.get(&job(MOST_PICTURES + 49)), Out::Pending), "the most recent survives");
    }

    #[test]
    fn math_and_diagrams_come_back_as_textures() {
        let ctx = egui::Context::default();
        let mut t = Typesetter::new(&ctx);
        let math = Job::Math { latex: r"\frac{a}{b} + \sqrt{x^2}".into(), display: true, size: 16, color: [20, 20, 20, 255] };
        let bad = Job::Math { latex: r"\frac{a".into(), display: false, size: 16, color: [20, 20, 20, 255] };
        let diagram = Job::Diagram { source: "graph TD\n  A --> B".into(), dark: false };
        assert!(matches!(t.get(&math), Out::Pending));
        let _ = t.get(&bad);
        let _ = t.get(&diagram);
        let start = std::time::Instant::now();
        loop {
            t.poll();
            let all_done = [&math, &bad, &diagram].iter().all(|j| !matches!(t.get(j), Out::Pending));
            if all_done {
                break;
            }
            assert!(start.elapsed().as_secs() < 60, "rendering took too long");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let Out::Ready(p) = t.get(&math) else { panic!("math should render") };
        assert!(p.size.x > 10.0 && p.size.y > 10.0 && p.baseline > 0.0 && p.baseline <= p.size.y + 0.5, "{:?} {}", p.size, p.baseline);
        assert!(matches!(t.get(&bad), Out::Failed(_)));
        let Out::Ready(d) = t.get(&diagram) else { panic!("diagram should render") };
        assert!(d.size.x > 20.0 && d.size.y > 20.0);
    }

    #[test]
    fn zoomed_diagrams_are_drawn_again_sharper_and_kept_few() {
        assert_eq!(zoom_bucket(1.0), None);
        assert_eq!(zoom_bucket(1.5), None);
        assert_eq!(zoom_bucket(1.6), Some(2.0));
        assert_eq!(zoom_bucket(2.5), Some(3.0));
        assert_eq!(zoom_bucket(7.9), Some(8.0));
        assert_eq!(zoom_bucket(50.0), Some(12.0));
        assert_eq!(zoom_bucket(f32::NAN), None);
        let ctx = egui::Context::default();
        let mut t = Typesetter::new(&ctx);
        let wait = |t: &mut Typesetter, job: &Job, bucket: Option<f32>| {
            let start = std::time::Instant::now();
            loop {
                t.poll();
                let out = match bucket {
                    Some(b) => t.get_zoomed(job, b),
                    None => t.get(job),
                };
                match out {
                    Out::Ready(p) => return p,
                    Out::Failed(e) => panic!("{e}"),
                    Out::Pending => {}
                }
                assert!(start.elapsed().as_secs() < 60, "rendering took too long");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let job = Job::Diagram { source: "graph TD\n  A --> B --> C".into(), dark: false };
        let base = wait(&mut t, &job, None);
        let sharp = wait(&mut t, &job, Some(4.0));
        assert_eq!(sharp.size, base.size);
        let (bw, sw) = (base.texture.resolution()[0] as f32, sharp.texture.resolution()[0] as f32);
        assert!(sw > bw * 2.4, "{bw} → {sw}");
        for i in 0..MOST_ZOOMED_PICTURES + 4 {
            let j = Job::Diagram { source: format!("graph TD\n  A{i} --> B"), dark: false };
            let _ = wait(&mut t, &j, Some(2.0));
        }
        t.evict_zoomed();
        assert!(t.zoomed.len() <= MOST_ZOOMED_PICTURES);
        assert_eq!(t.zoomed.values().map(|e| e.bytes).sum::<usize>(), t.zoomed_bytes);
        assert!(!t.cache.is_empty(), "the ordinary pictures stay");
    }
}
