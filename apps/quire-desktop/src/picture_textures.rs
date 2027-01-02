// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use egui::load::{BytesLoader as _, ImagePoll, LoadError, SizeHint, SizedTexture, TextureLoadResult, TextureLoader, TexturePoll};
use egui::{Context, FrameDurations, Id, TextureHandle, TextureOptions, Vec2};

const MOST_TEXTURE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    uri: String,
    options: TextureOptions,
}

struct Picture {
    texture: Option<TextureHandle>,
    texture_bytes: usize,
    size: Vec2,
    last_used: u64,
}

#[derive(Default)]
struct State {
    pass: u64,
    pictures: HashMap<Key, Picture>,
}

impl State {
    fn bytes(&self) -> usize {
        self.pictures.values().map(|p| p.texture_bytes).sum()
    }
}

pub(crate) struct PictureTextures {
    most_bytes: usize,
    state: Mutex<State>,
}

pub(crate) fn install(ctx: &Context) {
    ctx.add_texture_loader(Arc::new(PictureTextures::holding(MOST_TEXTURE_BYTES)));
}

fn is_drawn_again_at_each_size(uri: &str) -> bool {
    uri.to_ascii_lowercase().ends_with(".svg")
}

fn is_costly_to_show_again(uri: &str) -> bool {
    quire_canvas::excalidraw::is_drawing(uri)
}

fn without_frame_number(uri: &str) -> &str {
    egui::decode_animated_image_uri(uri).map_or(uri, |(whole, _frame)| whole)
}

fn has_more_than_one_frame(ctx: &Context, uri: &str) -> bool {
    ctx.data(|d| d.get_temp::<FrameDurations>(Id::unique(uri))).is_some_and(|frames| frames.all().len() > 1)
}

fn drop_what_the_texture_was_made_from(ctx: &Context, uri: &str) {
    let uri = without_frame_number(uri);
    let loaders = ctx.loaders();
    for loader in loaders.bytes.lock().iter().filter(|loader| loader.id() != loaders.include.id()) {
        loader.forget(uri);
    }
    if !has_more_than_one_frame(ctx, uri) {
        for loader in loaders.image.lock().iter() {
            loader.forget(uri);
        }
    }
}

impl PictureTextures {
    fn holding(most_bytes: usize) -> Self {
        Self { most_bytes, state: Mutex::default() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn known(&self, key: &Key) -> Option<TexturePoll> {
        let mut state = self.lock();
        let pass = state.pass;
        let picture = state.pictures.get_mut(key)?;
        picture.last_used = pass;
        Some(match &picture.texture {
            Some(texture) => TexturePoll::Ready { texture: SizedTexture::new(texture.id(), picture.size) },
            None => TexturePoll::Pending { size: Some(picture.size) },
        })
    }
}

impl TextureLoader for PictureTextures {
    fn id(&self) -> &'static str {
        concat!(module_path!(), "::PictureTextures")
    }

    fn load(&self, ctx: &Context, uri: &str, options: TextureOptions, size_hint: SizeHint) -> TextureLoadResult {
        if is_drawn_again_at_each_size(uri) {
            return Err(LoadError::NotSupported);
        }
        let key = Key { uri: uri.to_string(), options };
        let known = self.known(&key);
        if let Some(ready @ TexturePoll::Ready { .. }) = known {
            return Ok(ready);
        }
        match ctx.try_load_image(uri, size_hint)? {
            ImagePoll::Pending { size } => Ok(known.unwrap_or(TexturePoll::Pending { size })),
            ImagePoll::Ready { image } => {
                let size = image.source_size();
                let texture = ctx.load_texture(uri, image, options);
                let texture_bytes = texture.byte_size();
                let shown = SizedTexture::new(texture.id(), size);
                let mut state = self.lock();
                let last_used = state.pass;
                state.pictures.insert(key, Picture { texture: Some(texture), texture_bytes, size, last_used });
                drop(state);
                drop_what_the_texture_was_made_from(ctx, uri);
                Ok(TexturePoll::Ready { texture: shown })
            }
        }
    }

    fn forget(&self, uri: &str) {
        self.lock().pictures.retain(|key, _| key.uri != uri && without_frame_number(&key.uri) != uri);
    }

    fn forget_all(&self) {
        self.lock().pictures.clear();
    }

    fn end_pass(&self, pass: u64) {
        let mut state = self.lock();
        state.pass = pass;
        let mut bytes = state.bytes();
        if bytes <= self.most_bytes {
            return;
        }
        let mut not_shown: Vec<&mut Picture> = state
            .pictures
            .iter_mut()
            .filter(|(key, p)| p.texture.is_some() && p.last_used + 1 < pass && !is_costly_to_show_again(&key.uri))
            .map(|(_, p)| p)
            .collect();
        not_shown.sort_unstable_by_key(|p| p.last_used);
        for picture in not_shown {
            if bytes <= self.most_bytes {
                break;
            }
            bytes -= std::mem::take(&mut picture.texture_bytes);
            picture.texture = None;
        }
    }

    fn byte_size(&self) -> usize {
        self.lock().bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: u32 = 64;
    const BYTES_OF_ONE: usize = (SIDE * SIDE * 4) as usize;

    fn context_with_pictures(format: image::ImageFormat, extension: &str, count: usize) -> (Context, Vec<String>) {
        let ctx = Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(SIDE, SIDE).write_to(&mut bytes, format).unwrap();
        let uris: Vec<String> = (0..count).map(|i| format!("bytes://{i}.{extension}")).collect();
        for uri in &uris {
            ctx.include_bytes(uri.clone(), bytes.get_ref().clone());
        }
        (ctx, uris)
    }

    fn ready(pictures: &PictureTextures, ctx: &Context, uri: &str) -> SizedTexture {
        let started = std::time::Instant::now();
        loop {
            match pictures.load(ctx, uri, TextureOptions::LINEAR, SizeHint::default()).unwrap() {
                TexturePoll::Ready { texture } => return texture,
                TexturePoll::Pending { .. } => std::thread::sleep(std::time::Duration::from_millis(2)),
            }
            assert!(started.elapsed().as_secs() < 30, "{uri} never loaded");
        }
    }

    fn decoded_bytes(ctx: &Context) -> usize {
        ctx.loaders().image.lock().iter().map(|l| l.byte_size()).sum()
    }

    #[test]
    fn a_picture_on_the_gpu_is_not_kept_decoded_as_well() {
        for (format, extension, frame) in [(image::ImageFormat::Png, "png", ""), (image::ImageFormat::WebP, "webp", "#0")] {
            let (ctx, uris) = context_with_pictures(format, extension, 1);
            let pictures = PictureTextures::holding(MOST_TEXTURE_BYTES);
            let uri = format!("{}{frame}", uris[0]);
            let first = ready(&pictures, &ctx, &uri);
            assert_eq!(decoded_bytes(&ctx), 0, "{extension}");
            assert_eq!(pictures.byte_size(), BYTES_OF_ONE);
            assert_eq!(ready(&pictures, &ctx, &uri), first, "shown again without decoding");
        }
    }

    #[test]
    fn pictures_not_shown_lately_make_room_and_keep_their_place() {
        let (ctx, uris) = context_with_pictures(image::ImageFormat::Png, "png", 3);
        let pictures = PictureTextures::holding(BYTES_OF_ONE);
        for (pass, uri) in (1..).zip(&uris) {
            ready(&pictures, &ctx, uri);
            pictures.end_pass(pass);
        }
        assert_eq!(pictures.byte_size(), BYTES_OF_ONE, "only the one on screen");
        let gone = pictures.load(&ctx, &uris[0], TextureOptions::LINEAR, SizeHint::default()).unwrap();
        assert_eq!(gone.size(), Some(Vec2::splat(SIDE as f32)), "its size is known while it loads again");
        ready(&pictures, &ctx, &uris[0]);
    }

    #[test]
    fn a_drawing_stays_because_it_is_drawn_on_the_ui_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Plan.excalidraw");
        std::fs::write(&path, r#"{"type":"excalidraw","version":2,"elements":[]}"#).unwrap();
        let (ctx, uris) = context_with_pictures(image::ImageFormat::Png, "png", 1);
        crate::drawing_ui::install(&ctx);
        let pictures = PictureTextures::holding(1);
        let drawing = ready(&pictures, &ctx, &format!("file://{}", path.display()));
        ready(&pictures, &ctx, &uris[0]);
        let bytes_of_the_drawing = pictures.byte_size() - BYTES_OF_ONE;
        pictures.end_pass(5);
        assert_eq!(pictures.byte_size(), bytes_of_the_drawing, "only the photo made room");
        assert_eq!(ready(&pictures, &ctx, &format!("file://{}", path.display())), drawing);
    }

    #[test]
    fn pictures_on_screen_stay_however_large_they_are() {
        let (ctx, uris) = context_with_pictures(image::ImageFormat::Png, "png", 3);
        let pictures = PictureTextures::holding(1);
        for pass in 1..5 {
            for uri in &uris {
                ready(&pictures, &ctx, uri);
            }
            pictures.end_pass(pass);
            assert_eq!(pictures.byte_size(), 3 * BYTES_OF_ONE);
        }
    }

    #[test]
    fn forgetting_a_picture_forgets_every_frame_of_it() {
        let (ctx, uris) = context_with_pictures(image::ImageFormat::WebP, "webp", 2);
        let pictures = PictureTextures::holding(MOST_TEXTURE_BYTES);
        for uri in &uris {
            ready(&pictures, &ctx, &format!("{uri}#0"));
        }
        pictures.forget(&uris[0]);
        assert_eq!(pictures.byte_size(), BYTES_OF_ONE);
    }

    #[test]
    fn sketches_are_left_to_the_loader_that_draws_each_size() {
        let pictures = PictureTextures::holding(MOST_TEXTURE_BYTES);
        let asked = pictures.load(&Context::default(), "file:///a.SVG", TextureOptions::LINEAR, SizeHint::default());
        assert!(matches!(asked, Err(LoadError::NotSupported)));
    }
}
