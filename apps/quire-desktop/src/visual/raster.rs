// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::HashMap;

use egui::epaint::{ImageData, Primitive, Vertex};
use egui::{Color32, Pos2, TextureId, TexturesDelta};

struct Texture {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

impl Texture {
    fn texel(&self, x: i64, y: i64) -> [f32; 4] {
        let clamped = |v: i64, n: usize| usize::try_from(v).unwrap_or(0).min(n.saturating_sub(1));
        self.pixels[clamped(y, self.size[1]) * self.size[0] + clamped(x, self.size[0])].to_array().map(f32::from)
    }

    fn sample(&self, uv: Pos2) -> [f32; 4] {
        let (x, y) = (uv.x * self.size[0] as f32 - 0.5, uv.y * self.size[1] as f32 - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let (fx, fy) = (x - left, y - top);
        let (left, top) = (left as i64, top as i64);
        let corners = [self.texel(left, top), self.texel(left + 1, top), self.texel(left, top + 1), self.texel(left + 1, top + 1)];
        let weights = [(1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy];
        std::array::from_fn(|channel| corners.iter().zip(weights).map(|(c, w)| c[channel] * w).sum())
    }
}

#[derive(Default)]
pub(super) struct Rasterizer {
    textures: HashMap<TextureId, Texture>,
}

impl Rasterizer {
    #[expect(clippy::iter_over_hash_type, reason = "each texture is changed on its own, so the order makes no difference")]
    pub(super) fn update(&mut self, mut delta: TexturesDelta) {
        for (id, images) in std::mem::take(&mut delta.set) {
            for image in images {
                let ImageData::Color(colors) = &image.image;
                let size = colors.resolution();
                match image.pos {
                    None => {
                        self.textures.insert(id, Texture { size, pixels: colors.pixels().to_vec() });
                    }
                    Some([x, y]) => {
                        let Some(texture) = self.textures.get_mut(&id) else { continue };
                        for (row, pixels) in colors.pixels().chunks(size[0]).enumerate() {
                            let start = (y + row) * texture.size[0] + x;
                            texture.pixels[start..start + size[0]].copy_from_slice(pixels);
                        }
                    }
                }
            }
        }
        for id in std::mem::take(&mut delta.free) {
            self.textures.remove(&id);
        }
    }

    pub(super) fn draw(&self, primitives: &[egui::ClippedPrimitive], size: [usize; 2], scale: f32) -> image::RgbaImage {
        let mut canvas = Canvas { size, pixels: vec![[0.0, 0.0, 0.0, 255.0]; size[0] * size[1]] };
        for clipped in primitives {
            let Primitive::Mesh(mesh) = &clipped.primitive else { continue };
            let Some(texture) = self.textures.get(&mesh.texture_id) else { continue };
            let edge = |v: f32, n: usize| (v * scale).round().clamp(0.0, n as f32) as usize;
            let clip = [
                edge(clipped.clip_rect.min.x, size[0]),
                edge(clipped.clip_rect.min.y, size[1]),
                edge(clipped.clip_rect.max.x, size[0]),
                edge(clipped.clip_rect.max.y, size[1]),
            ];
            for triangle in mesh.triangles() {
                canvas.triangle(triangle.map(|i| mesh.vertices[i as usize]), texture, clip, scale);
            }
        }
        canvas.into_image()
    }
}

fn blend(texel: [f32; 4], tint: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| texel[i] * tint[i] / 255.0)
}

struct Canvas {
    size: [usize; 2],
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn triangle(&mut self, mut corners: [Vertex; 3], texture: &Texture, clip: [usize; 4], scale: f32) {
        for corner in &mut corners {
            corner.pos = (corner.pos.to_vec2() * scale).to_pos2();
        }
        let cross = |a: Pos2, b: Pos2, p: Pos2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        let mut area = cross(corners[0].pos, corners[1].pos, corners[2].pos);
        if area < 0.0 {
            corners.swap(1, 2);
            area = -area;
        }
        if area <= f32::EPSILON {
            return;
        }
        let [a, b, c] = corners;
        let owns_its_pixels = |from: Pos2, to: Pos2| to.y <= from.y && (to.y < from.y || to.x > from.x);
        let owned = [owns_its_pixels(b.pos, c.pos), owns_its_pixels(c.pos, a.pos), owns_its_pixels(a.pos, b.pos)];
        let low = |v: [f32; 3], from: usize| (v.into_iter().fold(f32::INFINITY, f32::min).floor().max(0.0) as usize).max(from);
        let high = |v: [f32; 3], to: usize| (v.into_iter().fold(0.0, f32::max).ceil() as usize).min(to);
        let (xs, ys) = ([a.pos.x, b.pos.x, c.pos.x], [a.pos.y, b.pos.y, c.pos.y]);
        let tints = corners.map(|v| v.color.to_array().map(f32::from));
        let flat =
            (a.uv == b.uv && b.uv == c.uv && a.color == b.color && b.color == c.color).then(|| blend(texture.sample(a.uv), tints[0]));
        for y in low(ys, clip[1])..high(ys, clip[3]) {
            for x in low(xs, clip[0])..high(xs, clip[2]) {
                let p = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                let weights = [cross(b.pos, c.pos, p), cross(c.pos, a.pos, p), cross(a.pos, b.pos, p)];
                if weights.iter().zip(owned).any(|(w, own)| *w < 0.0 || (*w == 0.0 && !own)) {
                    continue;
                }
                let source = flat.unwrap_or_else(|| {
                    let share = weights.map(|w| w / area);
                    let uv = a.uv.to_vec2() * share[0] + b.uv.to_vec2() * share[1] + c.uv.to_vec2() * share[2];
                    let tint = std::array::from_fn(|i| tints[0][i] * share[0] + tints[1][i] * share[1] + tints[2][i] * share[2]);
                    blend(texture.sample(uv.to_pos2()), tint)
                });
                let pixel = &mut self.pixels[y * self.size[0] + x];
                let behind = 1.0 - source[3] / 255.0;
                *pixel = std::array::from_fn(|i| (source[i] + pixel[i] * behind).min(255.0));
            }
        }
    }

    fn into_image(self) -> image::RgbaImage {
        let bytes = self.pixels.into_iter().flatten().map(|v| v.round() as u8).collect();
        image::RgbaImage::from_raw(self.size[0] as u32, self.size[1] as u32, bytes).expect("one pixel per canvas cell")
    }
}
