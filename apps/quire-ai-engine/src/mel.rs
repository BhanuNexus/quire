// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-FileCopyrightText: 2024 The HuggingFace Inc. team (candle)
// SPDX-FileCopyrightText: 2022 The ggml authors (whisper.cpp)
// SPDX-License-Identifier: AGPL-3.0-or-later AND (MIT OR Apache-2.0)

use candle_core::{Device, Result, Tensor};
use candle_transformers::models::whisper::{CHUNK_LENGTH, HOP_LENGTH, N_FFT};

const BINS: usize = N_FFT / 2 + 1;
const SILENCE: f32 = 1e-10;
const FRAMES_PADDED: usize = 100 * CHUNK_LENGTH / 2;

pub struct Mel {
    bands_by_frame: Vec<f32>,
    bands: usize,
}

impl Mel {
    pub fn of(samples: &[f32], filters: &[f32], bands: usize) -> Self {
        let frames = ((samples.len() / HOP_LENGTH).div_ceil(FRAMES_PADDED) + 1) * FRAMES_PADDED;
        let window = hann();
        let mut bands_by_frame = vec![0f32; frames * bands];
        let per_thread = frames.div_ceil(candle_core::utils::get_num_threads().max(1));
        std::thread::scope(|scope| {
            for (n, part) in bands_by_frame.chunks_mut(per_thread * bands).enumerate() {
                let window = &window;
                scope.spawn(move || {
                    for (i, frame) in part.chunks_exact_mut(bands).enumerate() {
                        log_mel_of_frame(samples, (n * per_thread + i) * HOP_LENGTH, window, filters, frame);
                    }
                });
            }
        });
        let loudest = bands_by_frame.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        for v in &mut bands_by_frame {
            *v = v.max(loudest - 8.0) / 4.0 + 1.0;
        }
        Self { bands_by_frame, bands }
    }

    pub const fn frames(&self) -> usize {
        self.bands_by_frame.len() / self.bands
    }

    pub fn segment(&self, from: usize, frames: usize, device: &Device) -> Result<Tensor> {
        let part = &self.bands_by_frame[from * self.bands..(from + frames) * self.bands];
        Tensor::from_slice(part, (1, frames, self.bands), device)?.transpose(1, 2)?.contiguous()
    }
}

fn hann() -> Vec<f32> {
    let two_pi = std::f32::consts::PI + std::f32::consts::PI;
    (0..N_FFT).map(|i| 0.5 * (1.0 - ((two_pi * i as f32) / N_FFT as f32).cos())).collect()
}

fn log_mel_of_frame(samples: &[f32], offset: usize, window: &[f32], filters: &[f32], out: &mut [f32]) {
    let heard = samples.get(offset..).unwrap_or_default();
    let mut input = [0f32; N_FFT];
    for ((x, w), s) in input.iter_mut().zip(window).zip(heard) {
        *x = w * s;
    }
    let mut power = fft(&input);
    for j in 0..N_FFT {
        power[j] = power[2 * j] * power[2 * j] + power[2 * j + 1] * power[2 * j + 1];
    }
    for j in 1..N_FFT / 2 {
        let mirrored = power[N_FFT - j];
        power[j] += mirrored;
    }
    for (v, filter) in out.iter_mut().zip(filters.as_chunks::<BINS>().0) {
        let (fours, rest) = power[..BINS].as_chunks::<4>();
        let (filter_fours, filter_rest) = filter.as_chunks::<4>();
        let mut sum = 0f32;
        for (p, f) in fours.iter().zip(filter_fours) {
            sum += p[0] * f[0] + p[1] * f[1] + p[2] * f[2] + p[3] * f[3];
        }
        for (p, f) in rest.iter().zip(filter_rest) {
            sum += p * f;
        }
        *v = sum.max(SILENCE).log10();
    }
}

fn fft(input: &[f32]) -> Vec<f32> {
    let n = input.len();
    if n == 1 {
        return vec![input[0], 0.0];
    }
    if n % 2 == 1 {
        return dft(input);
    }
    let even: Vec<f32> = input.iter().step_by(2).copied().collect();
    let odd: Vec<f32> = input.iter().skip(1).step_by(2).copied().collect();
    let (even, odd) = (fft(&even), fft(&odd));
    let two_pi = std::f32::consts::PI + std::f32::consts::PI;
    let mut out = vec![0f32; n * 2];
    for k in 0..n / 2 {
        let theta = two_pi * k as f32 / n as f32;
        let (re, im) = (theta.cos(), -theta.sin());
        let (re_odd, im_odd) = (odd[2 * k], odd[2 * k + 1]);
        out[2 * k] = even[2 * k] + re * re_odd - im * im_odd;
        out[2 * k + 1] = even[2 * k + 1] + re * im_odd + im * re_odd;
        out[2 * (k + n / 2)] = even[2 * k] - re * re_odd + im * im_odd;
        out[2 * (k + n / 2) + 1] = even[2 * k + 1] - re * im_odd - im * re_odd;
    }
    out
}

fn dft(input: &[f32]) -> Vec<f32> {
    let n = input.len();
    let two_pi = std::f32::consts::PI + std::f32::consts::PI;
    let mut out = Vec::with_capacity(2 * n);
    for k in 0..n {
        let (mut re, mut im) = (0f32, 0f32);
        for (j, x) in input.iter().enumerate() {
            let angle = two_pi * k as f32 * j as f32 / n as f32;
            re += x * angle.cos();
            im -= x * angle.sin();
        }
        out.push(re);
        out.push(im);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deltanet::tests::Rng;
    use candle_transformers::models::whisper::{Config, SAMPLE_RATE, audio::pcm_to_mel};

    const ROUNDING: f32 = 1e-5;

    fn assert_close(got: &[f32], want: &[f32], samples: usize) {
        assert_eq!(got.len(), want.len(), "{samples} samples");
        let furthest = got.iter().zip(want).map(|(g, w)| (g - w).abs()).fold(0.0, f32::max);
        assert!(furthest <= ROUNDING, "{samples} samples: {furthest}");
        assert!(got.iter().all(|g| g.is_finite()), "{samples} samples");
    }

    fn flat(t: &Tensor) -> Vec<f32> {
        t.flatten_all().unwrap().to_vec1().unwrap()
    }

    #[test]
    fn the_spectrogram_is_candles_within_rounding() {
        let bands = 80;
        let config = Config {
            num_mel_bins: bands,
            max_source_positions: 0,
            d_model: 0,
            encoder_attention_heads: 0,
            encoder_layers: 0,
            vocab_size: 0,
            max_target_positions: 0,
            decoder_attention_heads: 0,
            decoder_layers: 0,
            suppress_tokens: vec![],
        };
        let filters = crate::whisper::mel_filters(SAMPLE_RATE as f32, N_FFT, bands);
        let mut rng = Rng::new(11);
        for samples in [0, 1, 399, 12_345, 30 * SAMPLE_RATE, 31 * SAMPLE_RATE + 77] {
            let mut pcm = rng.vec(samples, 0.3);
            pcm.iter_mut().skip(5_000).take(3_000).for_each(|x| *x = 0.0);
            let whole = pcm_to_mel(&config, &pcm, &filters);
            let mel = Mel::of(&pcm, &filters, bands);
            let frames = mel.frames();
            assert_eq!(frames * bands, whole.len(), "{samples} samples");
            assert_close(&flat(&mel.segment(0, frames, &Device::Cpu).unwrap()), &whole, samples);
            let second = mel.segment(frames / 2, 100, &Device::Cpu).unwrap();
            let want = Tensor::from_vec(whole, (1, bands, frames), &Device::Cpu).unwrap().narrow(2, frames / 2, 100).unwrap();
            assert_eq!(second.dims(), want.dims(), "{samples} samples");
            assert_close(&flat(&second), &flat(&want), samples);
        }
    }
}
