use std::collections::HashMap;
use std::f32::consts::TAU;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use celari_audio::{AudioSource, RamAudioSource};
use celari_export::{
    ExportBackend, ExportCancel, ExportConfig, ExportError, ExportInputs, ExportPhase,
    ExportResolution, FfmpegSidecarBackend, ImageSequenceAudioBackend, SinglePngBackend,
    VideoFormat, WavBitDepth,
};
use celari_model::elements::{
    AudioClipPlacement, AudioKeyframeContent, AudioSyncMode, DisplayElement, FillRule, FillStyle,
    PathElement, SerializableBezPath, Transform2D, VectorGroup, VectorShape,
};
use celari_model::ids::{AudioAssetId, ClipId, ElementId};
use celari_model::project::{ColorRef, ColorRgba8, FrameRate, Project};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("celari-export-test-{label}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn rect_path(x0: f64, y0: f64, x1: f64, y1: f64) -> SerializableBezPath {
    SerializableBezPath::new(vec![
        PathElement::MoveTo([x0, y0]),
        PathElement::LineTo([x1, y0]),
        PathElement::LineTo([x1, y1]),
        PathElement::LineTo([x0, y1]),
        PathElement::ClosePath,
    ])
}

/// Builds the Roadmap 3.3 Digital Clapperboard A/V test project:
/// - 120 frames at 24 FPS, 48,000 Hz (160x120 stage)
/// - Full-stage white flash at frames `0, 24, 48, 96`
/// - Semi-transparent `rgba(200, 100, 50, 128)` square at `(20..60, 20..60)` on all frames
/// - 1 kHz sine pulses (2000 samples = 1 frame) placed at frames `0, 24, 48, 96`
fn build_clapperboard_project() -> (Project, HashMap<AudioAssetId, Arc<dyn AudioSource>>) {
    let mut project = Project::new_default();
    project.metadata.title = "Digital Clapperboard Test".to_string();
    project.settings.width = 160;
    project.settings.height = 120;
    project.settings.fps = FrameRate::FPS_24;
    project.settings.background_color = ColorRgba8::new(16, 20, 28, 255);
    project.settings.audio_sample_rate = 48_000;

    let white_flash = || {
        KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
            id: ElementId::new(),
            shapes: vec![VectorShape {
                id: ElementId::new(),
                path: rect_path(0.0, 0.0, 160.0, 120.0),
                fill: Some(FillStyle::Solid(ColorRef::Literal(ColorRgba8::WHITE))),
                stroke: None,
                fill_rule: FillRule::NonZero,
            }],
            transform: Transform2D::IDENTITY,
        })])
    };

    let mut flash_layer = Layer::new_empty("Flash", LayerKind::Normal);
    flash_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 1,
            content: white_flash(),
            tween: None,
            label: None,
        },
    );
    flash_layer.keyframes.insert(1, Keyframe::blank(23));
    flash_layer.keyframes.insert(
        24,
        Keyframe {
            duration: 1,
            content: white_flash(),
            tween: None,
            label: None,
        },
    );
    flash_layer.keyframes.insert(25, Keyframe::blank(23));
    flash_layer.keyframes.insert(
        48,
        Keyframe {
            duration: 1,
            content: white_flash(),
            tween: None,
            label: None,
        },
    );
    flash_layer.keyframes.insert(49, Keyframe::blank(47));
    flash_layer.keyframes.insert(
        96,
        Keyframe {
            duration: 1,
            content: white_flash(),
            tween: None,
            label: None,
        },
    );
    flash_layer.keyframes.insert(97, Keyframe::blank(23));

    // Layer 1: semi-transparent rectangle across all 120 frames to verify straight-alpha export.
    let mut overlay_layer = Layer::new_empty("SemiTransparentOverlay", LayerKind::Normal);
    overlay_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 120,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                id: ElementId::new(),
                shapes: vec![VectorShape {
                    id: ElementId::new(),
                    path: rect_path(20.0, 20.0, 60.0, 60.0),
                    fill: Some(FillStyle::Solid(ColorRef::Literal(ColorRgba8::new(
                        200, 100, 50, 128,
                    )))),
                    stroke: None,
                    fill_rule: FillRule::NonZero,
                }],
                transform: Transform2D::IDENTITY,
            })]),
            tween: None,
            label: None,
        },
    );

    // 1 kHz sine pulse lasting exactly 1 video frame (2000 samples at 48 kHz / 24 FPS).
    let asset_id = AudioAssetId::new();
    let pulse_frames = 2000usize;
    let mut pulse_samples = Vec::with_capacity(pulse_frames * 2);
    for i in 0..pulse_frames {
        let t = i as f32 / 48_000.0;
        let sample = 0.8 * (TAU * 1000.0 * t).sin();
        pulse_samples.push(sample);
        pulse_samples.push(sample);
    }
    let mut audio_assets: HashMap<AudioAssetId, Arc<dyn AudioSource>> = HashMap::new();
    audio_assets.insert(
        asset_id,
        Arc::new(RamAudioSource::new(48_000, 2, pulse_samples)),
    );

    let mut audio_layer = Layer::new_empty("ClapperAudio", LayerKind::Audio);
    for (start, dur) in [(0_u32, 24_u32), (24, 24), (48, 48), (96, 24)] {
        audio_layer.keyframes.insert(
            start,
            Keyframe {
                duration: dur,
                content: KeyframeContent::Audio(AudioKeyframeContent {
                    clips: vec![AudioClipPlacement {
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
                    }],
                }),
                tween: None,
                label: None,
            },
        );
    }

    project.scenes[0].timeline.layers = vec![flash_layer, overlay_layer, audio_layer];
    project
        .validate_invariants()
        .expect("clapperboard project invariants");

    (project, audio_assets)
}

fn decode_png_rgba8(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = File::open(path).expect("open png");
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().expect("read png info");
    assert_eq!(reader.info().color_type, png::ColorType::Rgba);
    assert_eq!(reader.info().bit_depth, png::BitDepth::Eight);
    let mut buf = vec![0u8; reader.output_buffer_size().expect("png output buffer size")];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

fn pixel_at(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * width + x) * 4) as usize;
    [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
}

#[test]
fn clapperboard_image_sequence_and_wav_straight_alpha_and_manifest() {
    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("seq");

    let config = ExportConfig {
        output_path: temp.path.clone(),
        scene_index: 0,
        frame_range: None,
        resolution: ExportResolution::Scale(1.0),
        transparent_background: true,
        file_prefix: "clapper".to_string(),
        wav_bit_depth: WavBitDepth::Int24,
        prefer_gpu: false, // Deterministic headless verification
        ..ExportConfig::default()
    };

    let mut seen_phases = Vec::new();
    let backend = ImageSequenceAudioBackend::new();
    let report = backend
        .export(&inputs, &config, None, &mut |p| {
            seen_phases.push(p.phase);
        })
        .expect("image+wav export should succeed");

    assert_eq!(report.frames_exported, 120);
    assert_eq!(report.width, 160);
    assert_eq!(report.height, 120);
    assert_eq!(report.fps, FrameRate::FPS_24);
    assert_eq!(report.audio_sample_rate, 48_000);
    assert_eq!(report.audio_samples_written, 240_000);
    assert!(!report.used_gpu);
    assert!(seen_phases.contains(&ExportPhase::PreparingAudio));
    assert!(seen_phases.contains(&ExportPhase::RenderingFrames));
    assert!(seen_phases.contains(&ExportPhase::Finalizing));

    // Verify exactly 120 PNG files exist with 1-based 6-digit padding.
    let frames_dir = temp.path.join("frames");
    let png_count = fs::read_dir(&frames_dir)
        .expect("read frames dir")
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "png"))
        .count();
    assert_eq!(png_count, 120);
    assert!(frames_dir.join("clapper_000001.png").exists());
    assert!(frames_dir.join("clapper_000120.png").exists());

    // Check flash frames (0, 24, 48, 96 -> 1-based 1, 25, 49, 97) and non-flash frames.
    for flash_frame in [0_u32, 24, 48, 96] {
        let png_path = frames_dir.join(format!("clapper_{:06}.png", flash_frame + 1));
        let (w, h, rgba) = decode_png_rgba8(&png_path);
        assert_eq!((w, h), (160, 120));
        // Outside overlay at (100, 80): pure opaque white flash.
        assert_eq!(pixel_at(&rgba, w, 100, 80), [255, 255, 255, 255]);
    }

    // Non-flash frame 1 (file 000002.png): transparent background outside overlay,
    // and straight-alpha RGB [~200, ~100, ~50, ~128] inside overlay (no premultiplied dark halo!).
    let (_, _, non_flash_rgba) = decode_png_rgba8(&frames_dir.join("clapper_000002.png"));
    assert_eq!(pixel_at(&non_flash_rgba, 160, 100, 80), [0, 0, 0, 0]);
    let semi_px = pixel_at(&non_flash_rgba, 160, 40, 40);
    assert!(
        (semi_px[0] as i16 - 200).abs() <= 2
            && (semi_px[1] as i16 - 100).abs() <= 2
            && (semi_px[2] as i16 - 50).abs() <= 2
            && (semi_px[3] as i16 - 128).abs() <= 1,
        "expected straight-alpha RGBA near [200, 100, 50, 128], got {semi_px:?}"
    );

    // Verify manifest_export.json.
    let manifest_path = temp.path.join("manifest_export.json");
    let manifest: serde_json::Value =
        serde_json::from_reader(File::open(&manifest_path).expect("open manifest"))
            .expect("parse manifest");
    assert_eq!(manifest["fps"]["num"], 24);
    assert_eq!(manifest["fps"]["den"], 1);
    assert_eq!(manifest["fps"]["f64"], 24.0);
    assert_eq!(manifest["resolution"]["width"], 160);
    assert_eq!(manifest["resolution"]["height"], 120);
    assert_eq!(manifest["frame_range"]["start"], 0);
    assert_eq!(manifest["frame_range"]["end"], 120);
    assert_eq!(manifest["frame_range"]["count"], 120);
    assert_eq!(manifest["transparent_background"], true);
    assert_eq!(
        manifest["audio"]["path"],
        "audio/clapper_master_48khz_24bit.wav"
    );
    assert_eq!(manifest["audio"]["total_samples"], 240_000);
    let manifest_frames = manifest["frames"].as_array().expect("frames array");
    assert_eq!(manifest_frames.len(), 120);
    assert_eq!(manifest_frames[0], "frames/clapper_000001.png");
    assert_eq!(manifest_frames[119], "frames/clapper_000120.png");

    // Read back WAV via hound and verify exact sample count and 1 kHz impulse locations.
    let wav_path = temp.path.join("audio/clapper_master_48khz_24bit.wav");
    let mut reader = hound::WavReader::open(&wav_path).expect("open wav");
    let spec = reader.spec();
    assert_eq!(spec.channels, 2);
    assert_eq!(spec.sample_rate, 48_000);
    assert_eq!(spec.bits_per_sample, 24);
    assert_eq!(spec.sample_format, hound::SampleFormat::Int);

    let samples_i32: Vec<i32> = reader
        .samples::<i32>()
        .collect::<Result<Vec<_>, _>>()
        .expect("read wav samples");
    assert_eq!(
        samples_i32.len(),
        2 * FrameRate::FPS_24.frame_to_sample(120, 48_000) as usize
    );
    assert_eq!(samples_i32.len(), 480_000);

    // Check peak amplitude in each expected 1-frame window vs silence outside.
    let flash_frames = [0_u32, 24, 48, 96];
    for f in 0..120_u32 {
        let s0 = FrameRate::FPS_24.frame_to_sample(f, 48_000) as usize;
        let s1 = FrameRate::FPS_24.frame_to_sample(f + 1, 48_000) as usize;
        let max_abs = samples_i32[s0 * 2..s1 * 2]
            .iter()
            .map(|&v| v.abs())
            .max()
            .unwrap_or(0);
        if flash_frames.contains(&f) {
            let norm = max_abs as f64 / 8_388_607.0;
            assert!(
                norm > 0.75,
                "expected 1 kHz pulse peak at frame {f}, got normalized amplitude {norm}"
            );
        } else {
            assert_eq!(max_abs, 0, "expected silence at frame {f}, got {max_abs}");
        }
    }
}

#[test]
fn image_sequence_supports_scale_2x_and_float32_wav() {
    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("scale2x");

    let config = ExportConfig {
        output_path: temp.path.clone(),
        frame_range: Some(0..4),
        resolution: ExportResolution::Scale(2.0),
        transparent_background: false,
        file_prefix: "scaled".to_string(),
        wav_bit_depth: WavBitDepth::Float32,
        prefer_gpu: false,
        ..ExportConfig::default()
    };

    let report = ImageSequenceAudioBackend::new()
        .export(&inputs, &config, None, &mut |_| {})
        .expect("scaled float32 export");

    assert_eq!((report.width, report.height), (320, 240));
    assert_eq!(report.frames_exported, 4);
    assert_eq!(report.audio_samples_written, 8_000);

    let (w, h, rgba) = decode_png_rgba8(&temp.path.join("frames/scaled_000002.png"));
    assert_eq!((w, h), (320, 240));
    // Opaque composited background outside overlay (scaled coordinates).
    assert_eq!(pixel_at(&rgba, w, 240, 180), [16, 20, 28, 255]);

    let mut wav = hound::WavReader::open(temp.path.join("audio/scaled_master_48khz_32f.wav"))
        .expect("open f32 wav");
    assert_eq!(wav.spec().sample_format, hound::SampleFormat::Float);
    assert_eq!(wav.spec().bits_per_sample, 32);
    let samples: Vec<f32> = wav
        .samples::<f32>()
        .collect::<Result<Vec<_>, _>>()
        .expect("read f32 samples");
    assert_eq!(samples.len(), 16_000);
}

#[test]
fn clapperboard_ffmpeg_mp4_and_av_sync_verification() {
    let Ok(ffmpeg_bin) = FfmpegSidecarBackend::resolve_ffmpeg_binary(None) else {
        // Gracefully skip if ffmpeg is not installed in the environment.
        return;
    };

    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("mp4");
    let mp4_path = temp.path.join("clapperboard.mp4");

    let config = ExportConfig {
        output_path: mp4_path.clone(),
        video_format: VideoFormat::Mp4H264,
        prefer_gpu: false,
        ffmpeg_path: Some(ffmpeg_bin.clone()),
        ..ExportConfig::default()
    };

    let report = FfmpegSidecarBackend::new()
        .export(&inputs, &config, None, &mut |_| {})
        .expect("ffmpeg mp4 export");

    assert_eq!(report.frames_exported, 120);
    assert!(mp4_path.exists());

    // Inspect streams with ffprobe.
    let ffprobe_out = Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(&mp4_path)
        .output()
        .expect("run ffprobe");
    assert!(
        ffprobe_out.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&ffprobe_out.stderr)
    );

    let probe: serde_json::Value =
        serde_json::from_slice(&ffprobe_out.stdout).expect("parse ffprobe json");
    let streams = probe["streams"].as_array().expect("streams array");
    assert_eq!(streams.len(), 2, "expected video + audio stream");

    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .expect("video stream");
    let audio = streams
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .expect("audio stream");

    assert_eq!(video["codec_name"], "h264");
    assert_eq!(video["pix_fmt"], "yuv420p");
    assert_eq!(video["width"], 160);
    assert_eq!(video["height"], 120);
    assert_eq!(video["r_frame_rate"], "24/1");
    assert_eq!(video["nb_frames"], "120");
    assert_eq!(video["color_space"], "bt709");
    assert_eq!(video["color_primaries"], "bt709");
    assert_eq!(video["color_transfer"], "iec61966-2-1");

    assert_eq!(audio["codec_name"], "aac");
    assert_eq!(audio["sample_rate"], "48000");
    assert_eq!(audio["channels"], 2);

    let v_dur: f64 = video["duration"]
        .as_str()
        .expect("video duration")
        .parse()
        .expect("parse video duration");
    let a_dur: f64 = audio["duration"]
        .as_str()
        .expect("audio duration")
        .parse()
        .expect("parse audio duration");
    assert!(
        (v_dur - 5.0).abs() < 0.005,
        "expected 5.0s video duration, got {v_dur}"
    );
    assert!(
        (v_dur - a_dur).abs() < 0.05,
        "video ({v_dur}s) and audio ({a_dur}s) durations diverged"
    );

    // Decode MP4 video back to raw gray frames and verify flash timing on exact frames 0, 24, 48, 96.
    let v_raw = Command::new(&ffmpeg_bin)
        .args(["-v", "error", "-i"])
        .arg(&mp4_path)
        .args(["-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"])
        .output()
        .expect("decode mp4 video");
    assert!(v_raw.status.success());
    let frame_bytes = 160 * 120;
    assert_eq!(v_raw.stdout.len(), 120 * frame_bytes);

    let mut detected_flash_frames = Vec::new();
    for f in 0..120 {
        let luma = v_raw.stdout[f * frame_bytes + 80 * 160 + 100];
        if luma > 200 {
            detected_flash_frames.push(f as u32);
        }
    }
    assert_eq!(detected_flash_frames, vec![0, 24, 48, 96]);

    // Decode MP4 audio back to mono f32le at 48 kHz and verify A/V sync within < 5 ms (240 samples).
    let a_raw = Command::new(&ffmpeg_bin)
        .args(["-v", "error", "-i"])
        .arg(&mp4_path)
        .args(["-vn", "-ac", "1", "-ar", "48000", "-f", "f32le", "pipe:1"])
        .output()
        .expect("decode mp4 audio");
    assert!(a_raw.status.success());

    let pcm: Vec<f32> = a_raw
        .stdout
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();

    for expected_frame in [0_u32, 24, 48, 96] {
        let expected_start = FrameRate::FPS_24.frame_to_sample(expected_frame, 48_000) as usize;
        // Search +/- 10 ms around expected start for onset where |sample| > 0.1.
        let search_lo = expected_start.saturating_sub(480);
        let search_hi = (expected_start + 2000).min(pcm.len());
        let first_active = (search_lo..search_hi)
            .find(|&idx| pcm[idx].abs() > 0.1)
            .unwrap_or_else(|| panic!("no audio pulse found near frame {expected_frame}"));
        let offset_samples = first_active.abs_diff(expected_start);
        let offset_ms = (offset_samples as f64 / 48_000.0) * 1000.0;
        assert!(
            offset_ms < 5.0,
            "frame {expected_frame} audio onset offset {offset_ms:.2} ms (>= 5 ms)"
        );
    }
}

#[test]
fn cancellation_aborts_cleanly_for_both_backends() {
    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("cancel");

    // Pre-cancelled token.
    let cancel_pre = ExportCancel::new();
    cancel_pre.cancel();

    let seq_cfg = ExportConfig {
        output_path: temp.path.join("seq_cancelled"),
        prefer_gpu: false,
        ..ExportConfig::default()
    };
    let res = ImageSequenceAudioBackend::new().export(&inputs, &seq_cfg, Some(&cancel_pre), &mut |_| {});
    assert!(matches!(res, Err(ExportError::Cancelled)));

    // Mid-export cancellation during frame rendering.
    let cancel_mid = ExportCancel::new();
    let cancel_clone = cancel_mid.clone();
    let seq_mid_cfg = ExportConfig {
        output_path: temp.path.join("seq_mid_cancel"),
        prefer_gpu: false,
        ..ExportConfig::default()
    };
    let res_mid = ImageSequenceAudioBackend::new().export(
        &inputs,
        &seq_mid_cfg,
        Some(&cancel_mid),
        &mut |p| {
            if p.phase == ExportPhase::RenderingFrames {
                cancel_clone.cancel();
            }
        },
    );
    assert!(matches!(res_mid, Err(ExportError::Cancelled)));

    // Pre-cancelled / mid-cancelled ffmpeg backend if ffmpeg is available.
    if FfmpegSidecarBackend::resolve_ffmpeg_binary(None).is_ok() {
        let mp4_path = temp.path.join("cancelled.mp4");
        let cancel_ffmpeg = ExportCancel::new();
        let cancel_ffmpeg_clone = cancel_ffmpeg.clone();
        let ff_cfg = ExportConfig {
            output_path: mp4_path.clone(),
            prefer_gpu: false,
            ..ExportConfig::default()
        };
        let res_ff = FfmpegSidecarBackend::new().export(
            &inputs,
            &ff_cfg,
            Some(&cancel_ffmpeg),
            &mut |p| {
                if p.phase == ExportPhase::EncodingVideo {
                    cancel_ffmpeg_clone.cancel();
                }
            },
        );
        assert!(matches!(res_ff, Err(ExportError::Cancelled)));
        assert!(!mp4_path.exists(), "partial mp4 output should be cleaned up on cancel");
    }
}

#[test]
fn missing_ffmpeg_binary_returns_structured_error() {
    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("missing_ffmpeg");

    let config = ExportConfig {
        output_path: temp.path.join("out.mp4"),
        ffmpeg_path: Some(PathBuf::from("/nonexistent/celari/ffmpeg_missing_bin")),
        ..ExportConfig::default()
    };

    let err = FfmpegSidecarBackend::new()
        .export(&inputs, &config, None, &mut |_| {})
        .expect_err("missing ffmpeg must fail");
    assert!(matches!(err, ExportError::FfmpegNotFound { .. }));
}

#[test]
fn clapperboard_ffmpeg_webm_vp9_opus_bt709() {
    let Ok(ffmpeg_bin) = FfmpegSidecarBackend::resolve_ffmpeg_binary(None) else {
        return;
    };

    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("webm");
    let webm_path = temp.path.join("clapperboard.webm");

    let config = ExportConfig {
        output_path: webm_path.clone(),
        frame_range: Some(0..24),
        video_format: VideoFormat::WebmVp9,
        prefer_gpu: false,
        ffmpeg_path: Some(ffmpeg_bin),
        ..ExportConfig::default()
    };

    let report = FfmpegSidecarBackend::new()
        .export(&inputs, &config, None, &mut |_| {})
        .expect("ffmpeg webm export");
    assert_eq!(report.frames_exported, 24);
    assert!(webm_path.exists());

    let ffprobe_out = Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(&webm_path)
        .output()
        .expect("run ffprobe on webm");
    assert!(ffprobe_out.status.success());

    let probe: serde_json::Value =
        serde_json::from_slice(&ffprobe_out.stdout).expect("parse webm ffprobe json");
    let streams = probe["streams"].as_array().expect("streams array");
    assert_eq!(streams.len(), 2);

    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .expect("video stream");
    let audio = streams
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .expect("audio stream");

    assert_eq!(video["codec_name"], "vp9");
    assert_eq!(video["pix_fmt"], "yuv420p");
    assert_eq!(video["color_space"], "bt709");
    assert_eq!(video["color_primaries"], "bt709");
    assert_eq!(video["color_transfer"], "iec61966-2-1");
    assert_eq!(video["r_frame_rate"], "24/1");

    assert_eq!(audio["codec_name"], "opus");
    assert_eq!(audio["sample_rate"], "48000");
    assert_eq!(audio["channels"], 2);
}

#[test]
fn config_validation_rejects_invalid_ranges_scales_and_odd_video_dims() {
    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("invalid_cfg");

    let empty_range = ExportConfig {
        output_path: temp.path.join("empty"),
        frame_range: Some(10..10),
        ..ExportConfig::default()
    };
    assert!(matches!(
        ImageSequenceAudioBackend::new().export(&inputs, &empty_range, None, &mut |_| {}),
        Err(ExportError::InvalidConfig(_))
    ));

    let bad_scale = ExportConfig {
        output_path: temp.path.join("bad_scale"),
        resolution: ExportResolution::Scale(0.0),
        ..ExportConfig::default()
    };
    assert!(matches!(
        ImageSequenceAudioBackend::new().export(&inputs, &bad_scale, None, &mut |_| {}),
        Err(ExportError::InvalidConfig(_))
    ));

    if FfmpegSidecarBackend::resolve_ffmpeg_binary(None).is_ok() {
        let odd_dims = ExportConfig {
            output_path: temp.path.join("odd.mp4"),
            resolution: ExportResolution::Custom {
                width: 161,
                height: 120,
            },
            ..ExportConfig::default()
        };
        assert!(matches!(
            FfmpegSidecarBackend::new().export(&inputs, &odd_dims, None, &mut |_| {}),
            Err(ExportError::InvalidConfig(_))
        ));
    }
}

#[test]
fn single_png_exports_transparent_and_opaque_frames() {
    let (project, audio_assets) = build_clapperboard_project();
    let inputs = ExportInputs::new(&project, &audio_assets);
    let temp = TempTestDir::new("single_png");

    // 1. Transparent background on non-flash frame 1 (straight-alpha RGBA).
    let transparent_path = temp.path.join("frame_transparent.png");
    let cfg_transparent = ExportConfig {
        output_path: transparent_path.clone(),
        frame_range: Some(1..2),
        resolution: ExportResolution::Scale(1.0),
        transparent_background: true,
        prefer_gpu: false,
        ..ExportConfig::default()
    };
    let report = SinglePngBackend::new()
        .export(&inputs, &cfg_transparent, None, &mut |_| {})
        .expect("single transparent PNG export");
    assert_eq!(report.frames_exported, 1);
    assert_eq!(report.generated_files, vec![transparent_path.clone()]);
    assert_eq!(report.audio_samples_written, 0);
    assert!(report.audio_path.is_none());

    let (w, h, rgba) = decode_png_rgba8(&transparent_path);
    assert_eq!((w, h), (160, 120));
    assert_eq!(pixel_at(&rgba, w, 100, 80), [0, 0, 0, 0]);
    let semi_px = pixel_at(&rgba, w, 40, 40);
    assert!(
        (semi_px[0] as i16 - 200).abs() <= 2
            && (semi_px[1] as i16 - 100).abs() <= 2
            && (semi_px[2] as i16 - 50).abs() <= 2
            && (semi_px[3] as i16 - 128).abs() <= 1,
        "expected straight-alpha RGBA near [200, 100, 50, 128], got {semi_px:?}"
    );

    // 2. Opaque background at 2x scale on non-flash frame 1.
    let opaque_path = temp.path.join("frame_opaque_2x.png");
    let cfg_opaque = ExportConfig {
        output_path: opaque_path.clone(),
        frame_range: Some(1..2),
        resolution: ExportResolution::Scale(2.0),
        transparent_background: false,
        prefer_gpu: false,
        ..ExportConfig::default()
    };
    let report_opaque = SinglePngBackend::new()
        .export(&inputs, &cfg_opaque, None, &mut |_| {})
        .expect("single opaque 2x PNG export");
    assert_eq!((report_opaque.width, report_opaque.height), (320, 240));
    let (w2, h2, rgba2) = decode_png_rgba8(&opaque_path);
    assert_eq!((w2, h2), (320, 240));
    assert_eq!(pixel_at(&rgba2, w2, 240, 180), [16, 20, 28, 255]);

    // 3. Cancellation aborts cleanly.
    let cancel = ExportCancel::new();
    cancel.cancel();
    let res = SinglePngBackend::new().export(&inputs, &cfg_transparent, Some(&cancel), &mut |_| {});
    assert!(matches!(res, Err(ExportError::Cancelled)));
}
