use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use rtrb::RingBuffer;

use celari_model::elements::{AudioClipPlacement, AudioKeyframeContent, AudioSyncMode};
use celari_model::ids::{AudioAssetId, ClipId};
use celari_model::project::{FrameRate, StageSettings};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind, Timeline};

use crate::decoder::{
    TARGET_CHANNELS, TARGET_SAMPLE_RATE, decode_bytes, encode_pcm16_wav_bytes,
};
use crate::engine::{
    AudioCommand, AudioEngine, AudioRenderKernel, RealtimeClipAudio, RealtimeTrackClip,
    RetiredResource, hann_fade_in_gain, hann_fade_out_gain, scrub_fade_samples,
    scrub_grain_samples,
};
use crate::mixer::{
    TimelineAudioClip, db_to_linear, fade_envelope, mix_offline, mix_timeline_offline, pan_gains,
};
use crate::storage::{
    AudioSource, RamAudioSource, build_audio_source_with_threshold,
    load_audio_source_from_media_source,
};
use crate::waveform::WaveformPeaks;

fn make_sine_stereo(sample_rate: u32, frames: usize, freq_hz: f32, amp: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = (TAU * freq_hz * (i as f32 / sample_rate as f32)).sin() * amp;
        out.push(s);
        out.push(s);
    }
    out
}

#[test]
fn wav_decode_and_resample_roundtrip() {
    let src_rate = 44_100_u32;
    let duration_secs = 0.5_f32;
    let src_frames = (src_rate as f32 * duration_secs) as usize;
    let freq = 1000.0_f32;

    // Mono 44.1 kHz sine WAV -> should decode and resample to 48 kHz stereo.
    let mut mono = Vec::with_capacity(src_frames);
    for i in 0..src_frames {
        mono.push((TAU * freq * (i as f32 / src_rate as f32)).sin() * 0.6);
    }
    let wav = encode_pcm16_wav_bytes(&mono, src_rate, 1);

    let decoded = decode_bytes(&wav, Some("wav")).expect("WAV decode should succeed");
    assert_eq!(decoded.sample_rate, TARGET_SAMPLE_RATE);
    assert_eq!(decoded.channels, TARGET_CHANNELS);

    let expected_frames = (src_frames as f64 * TARGET_SAMPLE_RATE as f64 / src_rate as f64).ceil() as u64;
    assert!(
        decoded.total_frames.abs_diff(expected_frames) <= 2,
        "expected ~{expected_frames} frames, got {}",
        decoded.total_frames
    );
    assert_eq!(
        decoded.samples_stereo_f32.len(),
        decoded.total_frames as usize * 2
    );

    // Check L==R (mono upmix) and peak amplitude preserved around 0.6 in steady state.
    let mid_start = decoded.total_frames as usize / 4;
    let mid_end = decoded.total_frames as usize * 3 / 4;
    let mut peak = 0.0_f32;
    for frame in mid_start..mid_end {
        let l = decoded.samples_stereo_f32[frame * 2];
        let r = decoded.samples_stereo_f32[frame * 2 + 1];
        assert!((l - r).abs() < 1e-4, "mono->stereo channels differ: {l} vs {r}");
        peak = peak.max(l.abs());
    }
    assert!(
        (peak - 0.6).abs() < 0.05,
        "expected resampled peak near 0.6, got {peak}"
    );
}

#[test]
fn hybrid_storage_ram_vs_streaming_policy() {
    let sample_rate = 48_000_u32;
    let frames = 10_000_usize;
    let samples = make_sine_stereo(sample_rate, frames, 440.0, 0.5);

    // Below threshold -> RAM
    let ram_decoded = crate::decoder::DecodedAudio {
        sample_rate,
        channels: 2,
        samples_stereo_f32: samples.clone(),
        total_frames: frames as u64,
    };
    let ram_src = build_audio_source_with_threshold(ram_decoded, 20_000).unwrap();
    assert!(!ram_src.is_streaming());
    assert!(ram_src.as_ram_samples().is_some());
    assert_eq!(ram_src.estimated_ram_bytes(), samples.len() * 4);

    // At/above threshold -> TempFile streaming block reader
    let stream_decoded = crate::decoder::DecodedAudio {
        sample_rate,
        channels: 2,
        samples_stereo_f32: samples.clone(),
        total_frames: frames as u64,
    };
    let stream_src = build_audio_source_with_threshold(stream_decoded, 5_000).unwrap();
    assert!(stream_src.is_streaming());
    assert!(stream_src.as_ram_samples().is_none());
    assert_eq!(stream_src.total_frames(), frames as u64);

    // Verify chunked reads across block boundaries (STREAM_BLOCK_FRAMES = 4096) match exact samples.
    let mut read_back = vec![0.0_f32; 1500 * 2];
    let read_n = stream_src.read_frames(3500, &mut read_back);
    assert_eq!(read_n, 1500);
    for (idx, (&got, &want)) in read_back
        .iter()
        .zip(samples[3500 * 2..5000 * 2].iter())
        .enumerate()
    {
        assert!(
            (got - want).abs() < 1e-6,
            "mismatch at sample {idx}: got {got}, want {want}"
        );
    }

    // Verify streaming decode directly from encoded WAV bytes with a small threshold,
    // including continuous resampling (44.1 kHz -> 48 kHz).
    let wav_44k = encode_pcm16_wav_bytes(&make_sine_stereo(44_100, 12_000, 440.0, 0.5), 44_100, 2);
    let direct_stream = load_audio_source_from_media_source(
        Box::new(std::io::Cursor::new(wav_44k)),
        Some("wav"),
        sample_rate,
        4_000,
    )
    .unwrap();
    assert!(direct_stream.is_streaming());
    let expected_48k = (12_000_f64 * 48_000_f64 / 44_100_f64).ceil() as u64;
    assert!(
        direct_stream.total_frames().abs_diff(expected_48k) <= 4,
        "got {}, expected ~{}",
        direct_stream.total_frames(),
        expected_48k
    );
}

#[test]
fn waveform_peaks_multilevel_accuracy() {
    let mut samples = vec![0.0_f32; 2048 * 2];
    // Put a positive spike at frame 100 and a negative spike at frame 700.
    samples[100 * 2] = 0.85;
    samples[700 * 2 + 1] = -0.92;

    let peaks = WaveformPeaks::from_stereo_f32(&samples, TARGET_SAMPLE_RATE);
    assert_eq!(peaks.levels.len(), 4);
    assert_eq!(peaks.levels[0].samples_per_bin, 64);
    assert_eq!(peaks.levels[1].samples_per_bin, 256);
    assert_eq!(peaks.levels[2].samples_per_bin, 1024);
    assert_eq!(peaks.levels[3].samples_per_bin, 4096);

    // Level 0 (64 samples/bin): frame 100 is bin 1 (100/64=1), frame 700 is bin 10 (700/64=10).
    assert!((peaks.levels[0].buckets[1].max - 0.85).abs() < 1e-6);
    assert!((peaks.levels[0].buckets[10].min - (-0.92)).abs() < 1e-6);

    // Level 2 (1024 samples/bin): both spikes are in bin 0.
    assert!((peaks.levels[2].buckets[0].max - 0.85).abs() < 1e-6);
    assert!((peaks.levels[2].buckets[0].min - (-0.92)).abs() < 1e-6);

    // Mip selection picks coarsest level <= samples_per_pixel.
    assert_eq!(
        peaks.level_for_samples_per_pixel(300.0).unwrap().samples_per_bin,
        256
    );
    assert_eq!(
        peaks.level_for_samples_per_pixel(20.0).unwrap().samples_per_bin,
        64
    );

    let queried = peaks.query_range(0, 2048, 2);
    assert_eq!(queried.len(), 2);
    assert!((queried[0].max - 0.85).abs() < 1e-6);
    assert!((queried[0].min - (-0.92)).abs() < 1e-6);
}

#[test]
fn db_pan_and_fade_math() {
    assert!((db_to_linear(0.0) - 1.0).abs() < 1e-6);
    assert!((db_to_linear(-6.0206) - 0.5).abs() < 1e-3);
    assert_eq!(db_to_linear(-120.0), 0.0);
    assert_eq!(db_to_linear(f32::NEG_INFINITY), 0.0);

    assert_eq!(pan_gains(0.0), (1.0, 1.0));
    assert_eq!(pan_gains(-1.0), (1.0, 0.0));
    assert_eq!(pan_gains(1.0), (0.0, 1.0));
    assert!((pan_gains(0.5).0 - 0.5).abs() < 1e-6);
    assert!((pan_gains(0.5).1 - 1.0).abs() < 1e-6);

    // Fade-in starts at 0.0, reaches 1.0 at fade_in_samples; fade-out reaches 0.0 at final sample.
    assert_eq!(fade_envelope(0, 100, 10, 10), 0.0);
    assert!((fade_envelope(5, 100, 10, 10) - 0.5).abs() < 1e-6);
    assert_eq!(fade_envelope(10, 100, 10, 10), 1.0);
    assert_eq!(fade_envelope(50, 100, 10, 10), 1.0);
    assert_eq!(fade_envelope(99, 100, 10, 10), 0.0);
}

/// Offline digital clapperboard impulse test (Section 3.3):
/// 1 kHz sine pulse at frames 0, 24, 48 (24 FPS, 48 kHz) verifying exact `S_total`
/// length and peak sample indices within 0-1 sample accuracy.
#[test]
fn offline_clapperboard_impulse_test() {
    let settings = StageSettings {
        fps: FrameRate::FPS_24,
        audio_sample_rate: 48_000,
        ..StageSettings::default()
    };
    let total_frames = 72_u32; // 3 seconds @ 24 FPS -> 144,000 stereo frames

    // Build a 1-cycle 1 kHz sine pulse of 48 samples (1 ms at 48 kHz).
    // sin(2*pi*1000 * t) has a unique positive peak at sample 12 (phase pi/2 = 1.0).
    let pulse_frames = 48_usize;
    let pulse_samples = make_sine_stereo(48_000, pulse_frames, 1000.0, 1.0);
    let pulse_source: Arc<dyn AudioSource> =
        Arc::new(RamAudioSource::new(48_000, 2, pulse_samples));

    let asset_id = AudioAssetId::new();
    let mut assets = HashMap::new();
    assets.insert(asset_id, pulse_source);

    let clapper_frames = [0_u32, 24, 48];
    let clips: Vec<TimelineAudioClip> = clapper_frames
        .iter()
        .map(|&start_frame| TimelineAudioClip {
            start_frame,
            span_frames: Some(1),
            placement: AudioClipPlacement {
                id: ClipId::new(),
                asset_id,
                sync_mode: AudioSyncMode::Event,
                trim_start_samples: 0,
                trim_end_samples: None,
                volume_db: 0.0,
                pan: 0.0,
                fade_in_samples: 0,
                fade_out_samples: 0,
                loop_count: 0,
            },
        })
        .collect();

    let mixed = mix_offline(&settings, total_frames, &clips, &assets).unwrap();
    let expected_s_total = settings.fps.frame_to_sample(total_frames, 48_000);
    assert_eq!(expected_s_total, 144_000);
    assert_eq!(mixed.len(), expected_s_total as usize * 2);

    // For each clapperboard frame, check exact start sample and peak sample index within 0-1 samples.
    for &f in &clapper_frames {
        let start_s = settings.fps.frame_to_sample(f, 48_000) as usize;
        // First peak of sin(2*pi*1000 * i / 48000) occurs at i = 12 (pi/2).
        let expected_peak_idx = start_s + 12;

        let window_start = start_s;
        let window_end = start_s + pulse_frames;
        let (peak_offset, peak_val) = (window_start..window_end)
            .map(|s| (s, mixed[s * 2]))
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .unwrap();

        assert!(
            (peak_val - 1.0).abs() < 1e-5,
            "expected clapperboard peak ~1.0 at frame {f}, got {peak_val}"
        );
        assert!(
            peak_offset.abs_diff(expected_peak_idx) <= 1,
            "frame {f}: peak at sample {peak_offset}, expected {expected_peak_idx}"
        );

        // Verify silence immediately before the pulse (when start_s > 0).
        if start_s > 0 {
            assert_eq!(mixed[(start_s - 1) * 2], 0.0);
        }
    }
}

#[test]
fn mixer_supports_stream_event_stop_trim_loop_pan_and_timeline() {
    let settings = StageSettings {
        fps: FrameRate::FPS_24,
        audio_sample_rate: 48_000,
        ..StageSettings::default()
    };
    // 1 frame @ 24 FPS / 48 kHz = 2000 samples.
    // Create a constant 1.0 stereo source of 4000 samples.
    let asset_id = AudioAssetId::new();
    let source: Arc<dyn AudioSource> =
        Arc::new(RamAudioSource::new(48_000, 2, vec![1.0_f32; 4000 * 2]));
    let mut assets = HashMap::new();
    assets.insert(asset_id, source);

    let mut audio_layer = Layer::new_empty("Audio 1", LayerKind::Audio);
    // Stream clip at frame 0 with span 1 frame (= 2000 samples), panned hard left, trimmed 1000..2000, looped once (total 2000 samples).
    audio_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 1,
            content: KeyframeContent::Audio(AudioKeyframeContent {
                clips: vec![AudioClipPlacement {
                    id: ClipId::new(),
                    asset_id,
                    sync_mode: AudioSyncMode::Stream,
                    trim_start_samples: 1000,
                    trim_end_samples: Some(2000),
                    volume_db: 0.0,
                    pan: -1.0,
                    fade_in_samples: 0,
                    fade_out_samples: 0,
                    loop_count: 1, // 1 repeat => 2 * 1000 = 2000 samples
                }],
            }),
            tween: None,
            label: None,
        },
    );
    // Event clip at frame 2 (= sample 4000), stopped at frame 3 (= sample 6000).
    audio_layer.keyframes.insert(
        2,
        Keyframe {
            duration: 1,
            content: KeyframeContent::Audio(AudioKeyframeContent {
                clips: vec![AudioClipPlacement {
                    id: ClipId::new(),
                    asset_id,
                    sync_mode: AudioSyncMode::Event,
                    trim_start_samples: 0,
                    trim_end_samples: Some(4000),
                    volume_db: 0.0,
                    pan: 1.0,
                    fade_in_samples: 0,
                    fade_out_samples: 0,
                    loop_count: 0,
                }],
            }),
            tween: None,
            label: None,
        },
    );
    audio_layer.keyframes.insert(
        3,
        Keyframe {
            duration: 1,
            content: KeyframeContent::Audio(AudioKeyframeContent {
                clips: vec![AudioClipPlacement {
                    id: ClipId::new(),
                    asset_id,
                    sync_mode: AudioSyncMode::Stop,
                    trim_start_samples: 0,
                    trim_end_samples: None,
                    volume_db: 0.0,
                    pan: 0.0,
                    fade_in_samples: 0,
                    fade_out_samples: 0,
                    loop_count: 0,
                }],
            }),
            tween: None,
            label: None,
        },
    );

    let timeline = Timeline {
        layers: vec![audio_layer],
    };
    let mixed = mix_timeline_offline(&settings, &timeline, 5, &assets).unwrap();
    assert_eq!(mixed.len(), 10_000 * 2);

    // Samples 0..2000: hard left (L=1.0, R=0.0)
    assert_eq!(mixed[0], 1.0);
    assert_eq!(mixed[1], 0.0);
    assert_eq!(mixed[1999 * 2], 1.0);
    assert_eq!(mixed[1999 * 2 + 1], 0.0);
    // Samples 2000..4000: silent gap
    assert_eq!(mixed[2000 * 2], 0.0);
    // Samples 4000..6000: Event panned hard right (L=0.0, R=1.0)
    assert_eq!(mixed[4000 * 2], 0.0);
    assert_eq!(mixed[4000 * 2 + 1], 1.0);
    assert_eq!(mixed[5999 * 2 + 1], 1.0);
    // Sample 6000+: stopped by AudioSyncMode::Stop
    assert_eq!(mixed[6000 * 2 + 1], 0.0);
}

/// Verifies Hann scrubbing grain envelope & early-retrigger crossfade continuity (audit A-04).
#[test]
fn hann_scrubbing_grain_continuity_and_crossfade() {
    // 1. Verify mathematical endpoints of 3 ms Hann fade functions.
    assert_eq!(hann_fade_in_gain(0, 144), 0.0);
    assert!((hann_fade_in_gain(143, 144) - 1.0).abs() < 1e-3);
    assert_eq!(hann_fade_out_gain(0, 144), 1.0);
    assert_eq!(hann_fade_out_gain(143, 144), 0.0);

    // 2. Verify grain duration >= 45 ms and at least 1/FPS.
    let g24 = scrub_grain_samples(48_000, FrameRate::FPS_24);
    assert_eq!(g24, 2160); // 45 ms @ 48 kHz > 2000 samples (1/24s)
    let g12 = scrub_grain_samples(48_000, FrameRate::FPS_12);
    assert_eq!(g12, 4000); // 1/12s = 83.3 ms > 45 ms
    let fade = scrub_fade_samples(48_000, g24);
    assert_eq!(fade, 144); // 3 ms @ 48 kHz

    // 3. Drive AudioRenderKernel directly with a constant DC 1.0 clip and retrigger a new grain
    // mid-grain to prove zero step discontinuities at start, retrigger crossfade, and end.
    let clock = Arc::new(AtomicU64::new(0));
    let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(32);
    let (retired_tx, mut retired_rx) = RingBuffer::<RetiredResource>::new(32);
    let mut kernel = AudioRenderKernel::new(48_000, clock, cmd_rx, retired_tx);

    let dc_clip = Arc::new(vec![1.0_f32; 20_000 * 2]);
    cmd_tx
        .push(AudioCommand::SetTrack {
            slot: 0,
            clip: Some(RealtimeTrackClip {
                start_sample: 0,
                play_len_samples: 20_000,
                trim_start_samples: 0,
                single_len_samples: 20_000,
                gain_l: 1.0,
                gain_r: 1.0,
                fade_in_samples: 0,
                fade_out_samples: 0,
                audio: RealtimeClipAudio::Ram(dc_clip),
            }),
        })
        .unwrap();

    // Trigger grain 1 at sample 0.
    cmd_tx
        .push(AudioCommand::ScrubAtSample {
            start_sample: 0,
            grain_samples: g24,
            fade_samples: fade,
        })
        .unwrap();

    // Render 500 samples (grain 1 is in steady-state plateau at 1.0).
    let mut out1 = vec![0.0_f32; 500 * 2];
    kernel.process_stereo_f32(&mut out1);
    assert_eq!(out1[0], 0.0); // Hann starts cleanly at 0
    assert!((out1[499 * 2] - 1.0).abs() < 1e-5);

    // Retrigger grain 2 early at frame 1 (sample 2000) while grain 1 is still active!
    cmd_tx
        .push(AudioCommand::ScrubAtSample {
            start_sample: 2000,
            grain_samples: g24,
            fade_samples: fade,
        })
        .unwrap();

    let mut out2 = vec![0.0_f32; 2500 * 2];
    kernel.process_stereo_f32(&mut out2);

    // Combine out1 and out2 and check that every single adjacent sample delta is small (no step jump!).
    let combined_left: Vec<f32> = out1
        .iter()
        .chain(out2.iter())
        .step_by(2)
        .copied()
        .collect();

    let max_step = combined_left
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);

    // Max slope of 144-sample Hann is pi / (2 * 144) ~= 0.0109 per sample!
    assert!(
        max_step < 0.025,
        "scrubbing grain produced discontinuous jump: max_step = {max_step}"
    );
    // Grain 2 finished by end of out2, returning cleanly to silence.
    assert_eq!(*combined_left.last().unwrap(), 0.0);

    while let Ok(r) = retired_rx.pop() {
        drop(r);
    }
}

#[test]
fn headless_engine_smoke_test() {
    let settings = StageSettings::default();
    let mut engine = AudioEngine::start_or_headless(&settings);

    let asset_id = AudioAssetId::new();
    let src: Arc<dyn AudioSource> =
        Arc::new(RamAudioSource::new(48_000, 2, make_sine_stereo(48_000, 4800, 440.0, 0.5)));
    let clip = TimelineAudioClip {
        start_frame: 0,
        span_frames: Some(2),
        placement: AudioClipPlacement {
            id: ClipId::new(),
            asset_id,
            sync_mode: AudioSyncMode::Stream,
            trim_start_samples: 0,
            trim_end_samples: None,
            volume_db: 0.0,
            pan: 0.0,
            fade_in_samples: 0,
            fade_out_samples: 0,
            loop_count: 0,
        },
    };
    engine.set_clips(&[(clip, src)]).unwrap();
    engine.seek_frame(0).unwrap();
    engine.play().unwrap();

    if !engine.has_audio_device() {
        let mut buf = vec![0.0_f32; 1024 * 2];
        assert!(engine.render_headless_block(&mut buf));
        assert_eq!(engine.current_sample(), 1024);
    }
    engine.pause().unwrap();
}
