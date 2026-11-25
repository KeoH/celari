//! Spike B Audio Demo & Benchmark:
//! - Generates a synthetic 44.1 kHz WAV track, decodes & resamples to 48 kHz via Symphonia + Rubato.
//! - Computes multi-level WaveformPeaks.
//! - Runs deterministic offline mix (`mix_offline`) and measures throughput.
//! - Opens `AudioEngine` (`cpal` + `rtrb` + atomic master clock), falling back cleanly to
//!   headless simulation if no hardware output device is present.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::Arc;
use std::time::{Duration, Instant};

use celari_audio::celari_model::elements::{AudioClipPlacement, AudioSyncMode};
use celari_audio::celari_model::ids::{AudioAssetId, ClipId};
use celari_audio::celari_model::project::{FrameRate, StageSettings};
use celari_audio::{
    AudioEngine, TARGET_SAMPLE_RATE, TimelineAudioClip, WaveformPeaks, build_audio_source,
    decode_bytes, encode_pcm16_wav_bytes, mix_offline,
};

fn main() {
    let settings = StageSettings {
        fps: FrameRate::FPS_24,
        audio_sample_rate: TARGET_SAMPLE_RATE,
        ..StageSettings::default()
    };

    // 1. Synthesize a 2-second 440 Hz stereo test WAV at 44.1 kHz.
    let src_rate = 44_100_u32;
    let src_frames = src_rate as usize * 2;
    let mut raw_stereo = Vec::with_capacity(src_frames * 2);
    for i in 0..src_frames {
        let t = i as f32 / src_rate as f32;
        let sample = (TAU * 440.0 * t).sin() * 0.4;
        raw_stereo.push(sample);
        raw_stereo.push(sample);
    }
    let wav_bytes = encode_pcm16_wav_bytes(&raw_stereo, src_rate, 2);

    // 2. Decode & resample to 48 kHz stereo f32.
    let t_decode = Instant::now();
    let decoded = decode_bytes(&wav_bytes, Some("wav")).expect("WAV decode failed");
    let decode_elapsed = t_decode.elapsed();
    println!(
        "Spike B: Decoded & resampled {} frames @ {} Hz in {:.2?}",
        decoded.total_frames, decoded.sample_rate, decode_elapsed
    );

    // 3. Wrap in hybrid AudioSource and build multi-level WaveformPeaks.
    let source = build_audio_source(decoded).expect("build_audio_source failed");
    let t_peaks = Instant::now();
    let peaks = WaveformPeaks::from_source(source.as_ref());
    println!(
        "Spike B: Built {} waveform mip levels in {:.2?}",
        peaks.levels.len(),
        t_peaks.elapsed()
    );

    // 4. Deterministic offline mix (48 frames = 2 seconds @ 24 FPS).
    let asset_id = AudioAssetId::new();
    let mut assets = HashMap::new();
    assets.insert(asset_id, Arc::clone(&source));

    let clip = TimelineAudioClip {
        start_frame: 0,
        span_frames: Some(48),
        placement: AudioClipPlacement {
            id: ClipId::new(),
            asset_id,
            sync_mode: AudioSyncMode::Stream,
            trim_start_samples: 0,
            trim_end_samples: None,
            volume_db: -3.0,
            pan: 0.0,
            fade_in_samples: 480,
            fade_out_samples: 480,
            loop_count: 0,
        },
    };

    let t_mix = Instant::now();
    let mixed = mix_offline(&settings, 48, std::slice::from_ref(&clip), &assets)
        .expect("mix_offline failed");
    println!(
        "Spike B: Mixed {} stereo frames ({} floats) offline in {:.2?}",
        mixed.len() / 2,
        mixed.len(),
        t_mix.elapsed()
    );

    // 5. Real-time engine + atomic clock + click-free scrubbing demo.
    let mut engine = AudioEngine::start_or_headless(&settings);
    println!(
        "Spike B: AudioEngine started (hardware_device={})",
        engine.has_audio_device()
    );
    engine.set_clips(&[(clip, source)]).expect("set_clips");

    // Scrub frames 0, 1, 2 (click-free 45ms Hann grains).
    for frame in [0_u32, 1, 2] {
        engine.scrub_frame(frame).expect("scrub_frame");
        if !engine.has_audio_device() {
            let mut blk = vec![0.0_f32; 512 * 2];
            engine.render_headless_block(&mut blk);
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // Play briefly and observe atomic clock advancing.
    engine.seek_frame(0).expect("seek_frame");
    engine.play().expect("play");
    if engine.has_audio_device() {
        std::thread::sleep(Duration::from_millis(120));
    } else {
        let mut blk = vec![0.0_f32; 1024 * 2];
        for _ in 0..5 {
            engine.render_headless_block(&mut blk);
        }
    }
    engine.pause().expect("pause");
    println!(
        "Spike B: Master atomic clock reached sample {} (frame {})",
        engine.current_sample(),
        engine.current_frame()
    );
}
