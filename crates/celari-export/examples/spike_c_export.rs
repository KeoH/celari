//! Spike C demo: renders a 120-frame synthetic 24 FPS animation with 1 kHz audio pulses
//! into both a pure-Rust PNG+WAV sequence and (if `ffmpeg` is installed) an MP4 video.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::Arc;

use celari_audio::{AudioSource, RamAudioSource};
use celari_export::{
    ExportBackend, ExportConfig, ExportInputs, ExportResolution, FfmpegSidecarBackend,
    ImageSequenceAudioBackend, VideoFormat, WavBitDepth,
};
use celari_model::elements::{
    AudioClipPlacement, AudioKeyframeContent, AudioSyncMode, DisplayElement, FillRule, FillStyle,
    PathElement, SerializableBezPath, Transform2D, TweenConfig, VectorGroup, VectorShape,
};
use celari_model::ids::{AudioAssetId, ClipId, ElementId};
use celari_model::project::{ColorRef, ColorRgba8, FrameRate, Project};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind};

fn rect_path(x0: f64, y0: f64, x1: f64, y1: f64) -> SerializableBezPath {
    SerializableBezPath::new(vec![
        PathElement::MoveTo([x0, y0]),
        PathElement::LineTo([x1, y0]),
        PathElement::LineTo([x1, y1]),
        PathElement::LineTo([x0, y1]),
        PathElement::ClosePath,
    ])
}

fn build_spike_c_project() -> (Project, HashMap<AudioAssetId, Arc<dyn AudioSource>>) {
    let mut project = Project::new_default();
    project.metadata.title = "Spike C Clapperboard".to_string();
    project.settings.width = 640;
    project.settings.height = 360;
    project.settings.fps = FrameRate::FPS_24;
    project.settings.background_color = ColorRgba8::new(19, 21, 26, 255);
    project.settings.audio_sample_rate = 48_000;

    let mut box_layer = Layer::new_empty("AnimatedBox", LayerKind::Normal);
    let make_box = |x: f64| {
        vec![DisplayElement::VectorObject(VectorGroup {
            id: ElementId::new(),
            shapes: vec![VectorShape {
                id: ElementId::new(),
                path: rect_path(0.0, 0.0, 96.0, 96.0),
                fill: Some(FillStyle::Solid(ColorRef::Literal(ColorRgba8::new(
                    0xE5, 0x90, 0x4D, 255,
                )))),
                stroke: None,
                fill_rule: FillRule::NonZero,
            }],
            transform: Transform2D {
                x,
                y: 132.0,
                ..Transform2D::IDENTITY
            },
        })]
    };

    box_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 119,
            content: KeyframeContent::Vector(make_box(40.0)),
            tween: Some(TweenConfig::ease_in_out()),
            label: Some("Start".to_string()),
        },
    );
    box_layer.keyframes.insert(
        119,
        Keyframe {
            duration: 1,
            content: KeyframeContent::Vector(make_box(504.0)),
            tween: None,
            label: Some("End".to_string()),
        },
    );

    let asset_id = AudioAssetId::new();
    let pulse_frames = 2000usize;
    let mut samples = Vec::with_capacity(pulse_frames * 2);
    for i in 0..pulse_frames {
        let t = i as f32 / 48_000.0;
        let v = 0.6 * (TAU * 1000.0 * t).sin();
        samples.push(v);
        samples.push(v);
    }
    let mut audio_assets: HashMap<AudioAssetId, Arc<dyn AudioSource>> = HashMap::new();
    audio_assets.insert(asset_id, Arc::new(RamAudioSource::new(48_000, 2, samples)));

    let mut audio_layer = Layer::new_empty("SyncBeeps", LayerKind::Audio);
    for (idx, frame) in [0_u32, 24, 48, 96].into_iter().enumerate() {
        let dur = match idx {
            0 => 24,
            1 => 24,
            2 => 48,
            _ => 24,
        };
        audio_layer.keyframes.insert(
            frame,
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

    project.scenes[0].timeline.layers = vec![box_layer, audio_layer];
    (project, audio_assets)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (project, audio_assets) = build_spike_c_project();
    let inputs = ExportInputs::new(&project, &audio_assets);

    let out_root = std::env::temp_dir().join("celari_spike_c_demo");
    let seq_dir = out_root.join("png_wav");
    let seq_config = ExportConfig {
        output_path: seq_dir.clone(),
        file_prefix: "spike_c".to_string(),
        transparent_background: true,
        wav_bit_depth: WavBitDepth::Int24,
        resolution: ExportResolution::Scale(1.0),
        ..ExportConfig::default()
    };

    let seq_backend = ImageSequenceAudioBackend::new();
    let seq_report = seq_backend.export(&inputs, &seq_config, None, &mut |p| {
        if p.current_frame % 30 == 0 || p.current_frame == p.total_frames {
            println!("[PNG+WAV] {:?}: {}/{} ({:.0}%)", p.phase, p.current_frame, p.total_frames, p.fraction * 100.0);
        }
    })?;
    println!(
        "Exported {} PNG frames + {} audio samples to {} in {:?} (gpu={})",
        seq_report.frames_exported,
        seq_report.audio_samples_written,
        seq_report.output_path.display(),
        seq_report.elapsed,
        seq_report.used_gpu
    );

    if FfmpegSidecarBackend::resolve_ffmpeg_binary(None).is_ok() {
        let mp4_path = out_root.join("spike_c.mp4");
        let mp4_config = ExportConfig {
            output_path: mp4_path,
            video_format: VideoFormat::Mp4H264,
            ..ExportConfig::default()
        };
        let mp4_backend = FfmpegSidecarBackend::new();
        let mp4_report = mp4_backend.export(&inputs, &mp4_config, None, &mut |p| {
            if p.current_frame % 30 == 0 || p.current_frame == p.total_frames {
                println!("[MP4] {:?}: {}/{} ({:.0}%)", p.phase, p.current_frame, p.total_frames, p.fraction * 100.0);
            }
        })?;
        println!(
            "Exported MP4 to {} in {:?} (gpu={})",
            mp4_report.output_path.display(),
            mp4_report.elapsed,
            mp4_report.used_gpu
        );
    } else {
        println!("ffmpeg not found on PATH; skipping MP4 export step");
    }

    Ok(())
}
