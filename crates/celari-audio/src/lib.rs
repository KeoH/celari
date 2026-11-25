//! Celari Audio: decoding, lock-free real-time mixer, scrubbing, and offline rendering.

pub mod decoder;
pub mod engine;
pub mod error;
pub mod mixer;
pub mod storage;
pub mod waveform;

#[cfg(test)]
mod tests;

pub use celari_model;
pub use decoder::{
    DecodedAudio, TARGET_CHANNELS, TARGET_SAMPLE_RATE, decode_bytes, decode_bytes_to_rate,
    decode_media_source, encode_pcm16_wav_bytes, resample_stereo_f32,
};
pub use engine::{
    AudioCommand, AudioEngine, AudioRenderKernel, MAX_REALTIME_TRACKS, MIN_SCRUB_GRAIN_MS,
    RealtimeClipAudio, RealtimeTrackClip, SCRUB_FADE_MS, hann_fade_in_gain, hann_fade_out_gain,
    scrub_fade_samples, scrub_grain_samples,
};
pub use error::{AudioError, AudioResult};
pub use mixer::{
    TimelineAudioClip, collect_timeline_audio_clips, db_to_linear, fade_envelope, mix_offline,
    mix_timeline_offline, pan_gains,
};
pub use storage::{
    AudioSource, RamAudioSource, STREAM_BLOCK_FRAMES, STREAMING_THRESHOLD_SECS,
    TempFileAudioSource, build_audio_source, build_audio_source_with_threshold,
    load_audio_source_from_bytes, streaming_threshold_frames,
};
pub use waveform::{DEFAULT_PEAK_RESOLUTIONS, PeakBucket, PeakLevel, WaveformPeaks};
