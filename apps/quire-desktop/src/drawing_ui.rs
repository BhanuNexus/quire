// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};

use egui::load::{ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use egui::{ColorImage, Context, RichText, Ui};
use quire_app::Workspace;
use quire_app::vault::NotePath;
use quire_canvas::excalidraw::{self, FileRef, Op, Rgba, Scene, Seg};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, Rect, Stroke};
use vello_cpu::peniko::{Color, ImageAlphaType};
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::panels::PanelOut;
use crate::theme::Palette;

const SCALE: f64 = 2.0;
const MAX_SIDE: f64 = 4096.0;

pub(crate) const NOTICE: &str = "Excalidraw drawing, shown as Markdown. Its picture:";

struct Pen<'a> {
    path: &'a mut BezPath,
    x: f64,
    y: f64,
}

impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to((self.x + f64::from(x), self.y - f64::from(y)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to((self.x + f64::from(x), self.y - f64::from(y)));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to((self.x + f64::from(cx0), self.y - f64::from(cy0)), (self.x + f64::from(x), self.y - f64::from(y)));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.curve_to(
            (self.x + f64::from(cx0), self.y - f64::from(cy0)),
            (self.x + f64::from(cx1), self.y - f64::from(cy1)),
            (self.x + f64::from(x), self.y - f64::from(y)),
        );
    }
    fn close(&mut self) {
        self.path.close_path();
    }
}

fn text_path(font: &FontRef<'_>, text: &str, size: f64, x: f64, baseline: f64, anchor: &str) -> BezPath {
    let px = Size::new(size as f32);
    let loc = LocationRef::default();
    let (map, metrics, outlines) = (font.charmap(), font.glyph_metrics(px, loc), font.outline_glyphs());
    let glyphs: Vec<_> = text.chars().filter_map(|c| map.map(c).or_else(|| map.map('?'))).collect();
    let width: f64 = glyphs.iter().map(|g| f64::from(metrics.advance_width(*g).unwrap_or(0.0))).sum();
    let mut pen_x = match anchor {
        "middle" => x - width / 2.0,
        "end" => x - width,
        _ => x,
    };
    let mut path = BezPath::new();
    for g in glyphs {
        if let Some(outline) = outlines.get(g) {
            let _ = outline.draw(DrawSettings::unhinted(px, loc), &mut Pen { path: &mut path, x: pen_x, y: baseline });
        }
        pen_x += f64::from(metrics.advance_width(g).unwrap_or(0.0));
    }
    path
}

fn color(c: Rgba) -> Color {
    let [r, g, b, a] = c.0;
    Color::from_rgba8(r, g, b, a)
}

fn bez(segs: &[Seg]) -> BezPath {
    let mut p = BezPath::new();
    for s in segs {
        match *s {
            Seg::Move(x, y) => p.move_to((x, y)),
            Seg::Line(x, y) => p.line_to((x, y)),
            Seg::Cubic(a, b, c, d, x, y) => p.curve_to((a, b), (c, d), (x, y)),
            Seg::Close => p.close_path(),
        }
    }
    p
}

fn blit(px: &mut [u8], w: usize, h: usize, img: &image::RgbaImage, dst: (f64, f64, f64, f64)) {
    let (x0, y0, dw, dh) = dst;
    if dw < 1.0 || dh < 1.0 || img.width() == 0 || img.height() == 0 {
        return;
    }
    let (sw, sh) = (f64::from(img.width()), f64::from(img.height()));
    let ys = (y0.max(0.0) as usize)..((y0 + dh).min(h as f64).max(0.0) as usize);
    let xs = (x0.max(0.0) as usize)..((x0 + dw).min(w as f64).max(0.0) as usize);
    for y in ys {
        let sy = (((y as f64 + 0.5 - y0) / dh * sh) as u32).min(img.height() - 1);
        for x in xs.clone() {
            let sx = (((x as f64 + 0.5 - x0) / dw * sw) as u32).min(img.width() - 1);
            let [r, g, b, a] = img.get_pixel(sx, sy).0;
            let i = (y * w + x) * 4;
            let af = f32::from(a) / 255.0;
            for (k, v) in [r, g, b].into_iter().enumerate() {
                px[i + k] = (f32::from(v) * af + f32::from(px[i + k]) * (1.0 - af)).round() as u8;
            }
            px[i + 3] = (f32::from(a) + f32::from(px[i + 3]) * (1.0 - af)).round() as u8;
        }
    }
}

pub(crate) fn render(scene: &Scene, image: &dyn Fn(&str) -> Option<image::RgbaImage>) -> (usize, usize, Vec<u8>) {
    let (x0, y0, x1, y1) = excalidraw::bounds(scene).unwrap_or((0.0, 0.0, 100.0, 60.0));
    let (x0, y0) = (x0 - excalidraw::PAD, y0 - excalidraw::PAD);
    let (dw, dh) = (x1 - x0 + excalidraw::PAD, y1 - y0 + excalidraw::PAD);
    let scale = SCALE.min(MAX_SIDE / dw.max(dh).max(1.0));
    let (w, h) = (((dw * scale).ceil() as u16).max(1), ((dh * scale).ceil() as u16).max(1));
    let to_px = Affine::translate((-x0, -y0)).then_scale(scale);
    let fonts = (FontRef::new(crate::theme::inter_regular()).ok(), FontRef::new(crate::theme::jetbrains_mono()).ok());
    let mut pixmap = Pixmap::new(w, h);
    let mut res = Resources::new();
    let over = RasterizerSettings { target_init: TargetInit::SrcOver, ..RasterizerSettings::default() };
    let mut ctx = RenderContext::new(w, h);
    ctx.set_transform(to_px);
    ctx.set_paint(color(scene.background.unwrap_or(Rgba::WHITE)));
    ctx.fill_rect(&Rect::new(x0, y0, x0 + dw, y0 + dh));
    for op in excalidraw::ops(scene) {
        match op {
            Op::Path { segs, fill, stroke, width, dash } => {
                let path = bez(&segs);
                if let Some(f) = fill {
                    ctx.set_paint(color(f));
                    ctx.fill_path(&path);
                }
                if let Some(s) = stroke {
                    ctx.set_paint(color(s));
                    ctx.set_stroke(Stroke::new(width).with_caps(Cap::Round).with_join(Join::Round).with_dashes(0.0, dash));
                    ctx.stroke_path(&path);
                }
            }
            Op::Text { lines, size, color: c, anchor, mono } => {
                let font = if mono { fonts.1.as_ref().or(fonts.0.as_ref()) } else { fonts.0.as_ref() };
                let Some(font) = font else { continue };
                ctx.set_paint(color(c));
                for (t, x, y) in lines {
                    ctx.fill_path(&text_path(font, &t, size, x, y, anchor));
                }
            }
            Op::Image { file_id, x, y, w: iw, h: ih } => {
                let Some(img) = image(&file_id) else { continue };
                ctx.flush();
                ctx.render_with(&mut pixmap, &mut res, over);
                ctx.reset();
                ctx.set_transform(to_px);
                let (px, py) = ((x - x0) * scale, (y - y0) * scale);
                blit(pixmap.data_as_u8_slice_mut(), usize::from(w), usize::from(h), &img, (px, py, iw * scale, ih * scale));
            }
        }
    }
    ctx.flush();
    ctx.render_with(&mut pixmap, &mut res, over);
    let rgba = pixmap.take_rgba8(ImageAlphaType::Alpha);
    (usize::from(w), usize::from(h), rgba)
}

static VAULT_ROOT: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

pub(crate) fn set_vault_root(root: Option<std::path::PathBuf>) {
    let same = VAULT_ROOT.read().is_ok_and(|r| *r == root);
    if !same && let Ok(mut r) = VAULT_ROOT.write() {
        *r = root;
    }
}

fn load_file(f: &FileRef, drawing: &Path, root: Option<&Path>) -> Option<image::RgbaImage> {
    use base64::Engine as _;
    let bytes = match f {
        FileRef::DataUrl(u) => {
            let data = u.split_once(";base64,")?.1;
            base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?
        }
        FileRef::Vault(rel) => {
            let root = root?.canonicalize().ok()?;
            let at = drawing.canonicalize().ok()?;
            let rel_drawing = at.strip_prefix(&root).ok()?.to_str()?.replace('\\', "/");
            let found = quire_app::drawings::embedded_file_at(&root, &NotePath::new(rel_drawing), rel)?;
            std::fs::read(found).ok()?
        }
    };
    decode_picture(&bytes, MAX_PICTURE_SIDE)
}

pub(crate) const MAX_PICTURE_SIDE: u32 = 8192;
const MAX_PICTURE_BYTES: u64 = 64 << 20;

pub(crate) fn decode_picture(bytes: &[u8], fit: u32) -> Option<image::RgbaImage> {
    let (w, h) = picture_size(bytes)?;
    if w == 0 || h == 0 || w > MAX_PICTURE_SIDE || h > MAX_PICTURE_SIDE || u64::from(w) * u64::from(h) * 4 > MAX_PICTURE_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_PICTURE_SIDE);
    limits.max_image_height = Some(MAX_PICTURE_SIDE);
    limits.max_alloc = Some(MAX_PICTURE_BYTES);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let fit = fit.clamp(1, MAX_PICTURE_SIDE);
    let img = if img.width() > fit || img.height() > fit { img.resize(fit, fit, image::imageops::FilterType::Triangle) } else { img };
    Some(img.to_rgba8())
}

pub(crate) fn picture_size(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()
}

pub(crate) fn picture(text: &str, path: &Path) -> Result<ColorImage, String> {
    let root = VAULT_ROOT.read().ok().and_then(|r| r.clone());
    picture_in(text, path, root.as_deref())
}

pub(crate) fn picture_in(text: &str, path: &Path, root: Option<&Path>) -> Result<ColorImage, String> {
    let scene = excalidraw::parse(text)?;
    let files = scene.files.clone();
    let (w, h, rgba) = render(&scene, &|id| load_file(files.get(id)?, path, root));
    Ok(ColorImage::from_rgba_unmultiplied([w, h], &rgba)
        .with_source_size(egui::Vec2::new(w as f32 / SCALE as f32, h as f32 / SCALE as f32)))
}

#[derive(Default)]
pub(crate) struct DrawingLoader {
    cache: Mutex<HashMap<u64, Arc<ColorImage>>>,
}

pub(crate) fn install(ctx: &Context) {
    ctx.add_image_loader(Arc::new(DrawingLoader::default()));
}

impl ImageLoader for DrawingLoader {
    fn id(&self) -> &'static str {
        concat!(module_path!(), "::DrawingLoader")
    }

    fn load(&self, _ctx: &Context, uri: &str, _size_hint: SizeHint) -> ImageLoadResult {
        let Some(path) = uri.strip_prefix("file://").filter(|p| excalidraw::is_drawing(p)) else {
            return Err(LoadError::NotSupported);
        };
        let text = std::fs::read_to_string(path).map_err(|e| LoadError::Loading(e.to_string()))?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let key = h.finish();
        let mut cache = self.cache.lock().map_err(|_| LoadError::Loading("the drawing cache is unavailable".into()))?;
        if let Some(img) = cache.get(&key) {
            return Ok(ImagePoll::Ready { image: Arc::clone(img) });
        }
        let img = Arc::new(picture(&text, Path::new(path)).map_err(LoadError::Loading)?);
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&img));
        Ok(ImagePoll::Ready { image: img })
    }

    fn forget(&self, _uri: &str) {}

    fn forget_all(&self) {
        if let Ok(mut c) = self.cache.lock() {
            c.clear();
        }
    }

    fn byte_size(&self) -> usize {
        self.cache.lock().map_or(0, |c| c.values().map(|i| i.pixels().len() * 4).sum())
    }
}

thread_local! {
    static SEEN: std::cell::RefCell<HashMap<String, Option<std::time::SystemTime>>> = std::cell::RefCell::new(HashMap::new());
}

fn show_picture(ui: &mut Ui, abs: &Path, max_w: f32, max_h: f32) {
    let uri = format!("file://{}", abs.display());
    let modified = std::fs::metadata(abs).and_then(|m| m.modified()).ok();
    let changed = SEEN.with_borrow_mut(|seen| seen.insert(uri.clone(), modified).is_some_and(|old| old != modified));
    if changed {
        ui.ctx().forget_image(&uri);
    }
    ui.add(egui::Image::new(uri).fit_to_original_size(1.0).max_width(max_w).max_height(max_h));
}

pub(crate) fn banner_available(ws: &Workspace) -> bool {
    ws.active_doc().and_then(|d| d.path.as_ref()).is_some_and(|p| excalidraw::is_drawing(p.as_str()))
}

pub(crate) fn banner(ui: &mut Ui, ws: &mut Workspace, _st: &mut crate::registry::FeatureUi, pal: &Palette) -> PanelOut {
    let Some(path) = ws.active_doc().and_then(|d| d.path.clone()) else { return PanelOut::default() };
    ui.horizontal(|ui| {
        ui.label(RichText::new(NOTICE).color(pal.muted));
        if ui.button("Edit drawing").clicked() {
            ws.request_ui(quire_app::workspace::UiRequest::OpenFile(path.clone()));
        }
    });
    if let Some(abs) =
        ws.vault().and_then(|v| v.storage().absolute(&path)).filter(|_| ws.vault().is_some_and(|v| v.locked_folder(&path).is_none()))
    {
        show_picture(ui, &abs, ui.available_width(), 360.0);
    }
    PanelOut::default()
}

pub(crate) fn locked_png(ws: &Workspace, path: &NotePath) -> Option<Vec<u8>> {
    let text = quire_app::drawings::read_drawing(ws, path).ok()?;
    let root = ws.vault_root().map(Path::to_path_buf);
    let scene = excalidraw::parse(&text).ok()?;
    let d = quire_canvas::drawing::Drawing::parse(&text).ok();
    let (w, h, rgba) = render(&scene, &|id| {
        let f = d.as_ref()?.file_ref(id)?;
        match &f {
            FileRef::DataUrl(_) => load_file(&f, Path::new(""), root.as_deref()),
            FileRef::Vault(rel) => {
                let bytes = match ws.attachment_source(rel)? {
                    quire_app::attach::AttachmentSource::Locked(p) => ws.read_locked_attachment(&p)?,
                    quire_app::attach::AttachmentSource::File(p) => std::fs::read(p).ok()?,
                };
                decode_picture(&bytes, MAX_PICTURE_SIDE)
            }
        }
    });
    quire_app::attach::encode_png(w as u32, h as u32, &rgba).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHAPES: &str = include_str!("../../../crates/quire-canvas/testdata/excalidraw/shapes.excalidraw");

    #[test]
    fn a_drawing_becomes_a_picture() {
        let img = picture(SHAPES, Path::new("/nowhere/shapes.excalidraw")).unwrap();
        let [w, h] = img.resolution();
        assert!(w > 800 && h > 600, "{w}×{h}: two pixels a unit");
        let at = |x: usize, y: usize| img.pixels()[y * w + x];
        assert_eq!(at(2, 2), egui::Color32::from_rgb(255, 249, 219), "the background colour");
        let has = |pred: &dyn Fn(egui::Color32) -> bool| img.pixels().iter().any(|p| pred(*p));
        assert!(has(&|p| p.g() > 200 && p.r() < 200 && p.b() < 200), "the green diamond");
        assert!(has(&|p| p.r() > 200 && p.g() < 80 && p.b() < 80), "the red ellipse");
        assert!(has(&|p| p.r() < 60 && p.g() < 60 && p.b() < 60), "dark strokes and text");
        assert!(has(&|p| p.b() > 230 && p.r() < 100 && p.g() > 120 && p.g() < 160), "the embedded blue picture");
    }

    #[test]
    fn a_picture_claiming_a_huge_size_is_refused_before_decoding_and_a_big_one_is_scaled() {
        let png = |w: u32, h: u32| {
            let mut out = Vec::new();
            image::RgbaImage::new(w, h).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
            out
        };
        assert!(decode_picture(&png(20_000, 1), 16_384).is_none(), "a side over the limit");
        let started = std::time::Instant::now();
        assert!(decode_picture(&png(8000, 8000), 16_384).is_none(), "over 64 MiB decoded");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let big = decode_picture(&png(3000, 1000), 2048).unwrap();
        assert_eq!((big.width(), big.height()), (2048, 683), "scaled to the texture's side");
        assert_eq!(decode_picture(&png(40, 20), 2048).map(|i| (i.width(), i.height())), Some((40, 20)));
        assert!(decode_picture(b"not a picture", 2048).is_none());
    }

    #[test]
    fn text_has_ink() {
        let font = FontRef::new(crate::theme::inter_regular()).unwrap();
        let p = text_path(&font, "Hi", 20.0, 10.0, 30.0, "start");
        let b = vello_cpu::kurbo::Shape::bounding_box(&p);
        assert!(b.x0 >= 10.0 && b.y1 <= 30.5 && b.width() > 10.0, "{b:?}");
        let centred = text_path(&font, "Hi", 20.0, 10.0, 30.0, "middle");
        assert!(vello_cpu::kurbo::Shape::bounding_box(&centred).x0 < 10.0);
    }
}
