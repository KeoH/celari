use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use tracing::warn;

use celari_model::elements::AudioSyncMode;
use celari_model::project::{FrameRate, StageSettings};

use crate::error::{AudioError, AudioResult};
use crate::mixer::{TimelineAudioClip, db_to_linear, fade_envelope, pan_gains};
use crate::storage::AudioSource;

/// Maximum pre-allocated tracks inside the real-time [`AudioRenderKernel`].
pub const MAX_REALTIME_TRACKS: usize = 64;

/// Command queue capacity between the UI/control thread and the audio callback.
const CMD_QUEUE_CAPACITY: usize = 256;

/// Retirement queue capacity so dropped `Arc` buffers are freed on the control thread, never in the callback.
const RETIRED_QUEUE_CAPACITY: usize = 512;

/// Streaming prefetch ring buffer capacity in stereo frames (~2 seconds at 48 kHz).
const STREAM_PREFETCH_FRAMES: usize = 96_000;

/// Minimum scrubbing grain window in milliseconds (audit A-04).
pub const MIN_SCRUB_GRAIN_MS: u64 = 45;

/// Scrubbing grain Hann fade-in / fade-out length in milliseconds (audit A-04).
pub const SCRUB_FADE_MS: u64 = 3;

/// Fixed scratch buffer size (in frames) inside the `cpal` callback (zero allocation).
const CALLBACK_SCRATCH_FRAMES: usize = 4096;

/// Computes the scrubbing grain length in samples (`>= max(45 ms, 1 / FPS)`).
#[inline]
pub fn scrub_grain_samples(sample_rate: u32, fps: FrameRate) -> u64 {
    let min_ms_samples = (sample_rate as u64 * MIN_SCRUB_GRAIN_MS).div_ceil(1000);
    let one_frame_samples = if fps.num > 0 && fps.den > 0 {
        ((sample_rate as f64 * fps.den as f64) / fps.num as f64).round() as u64
    } else {
        0
    };
    min_ms_samples.max(one_frame_samples).max(1)
}

/// Computes the 3 ms Hann fade length in samples for scrubbing grains.
#[inline]
pub fn scrub_fade_samples(sample_rate: u32, grain_samples: u64) -> u64 {
    let fade = (sample_rate as u64 * SCRUB_FADE_MS) / 1000;
    fade.max(1).min(grain_samples / 2)
}

/// Hann fade-in gain for `pos` in `[0, fade_len)`: smoothly rises from `0.0` to `1.0`.
#[inline]
pub fn hann_fade_in_gain(pos: u64, fade_len: u64) -> f32 {
    if fade_len == 0 || pos >= fade_len {
        return 1.0;
    }
    let t = pos as f32 / fade_len as f32;
    0.5 * (1.0 - (std::f32::consts::PI * t).cos())
}

/// Hann fade-out gain for `pos` in `[0, fade_len)`: smoothly falls from `1.0` to `0.0`.
#[inline]
pub fn hann_fade_out_gain(pos: u64, fade_len: u64) -> f32 {
    if fade_len <= 1 {
        return if pos == 0 { 1.0 } else { 0.0 };
    }
    if pos >= fade_len {
        return 0.0;
    }
    let t = pos as f32 / (fade_len - 1) as f32;
    0.5 * (1.0 + (std::f32::consts::PI * t).cos())
}

/// Pre-resolved RAM clip or streaming consumer slot inside the real-time kernel.
#[derive(Debug)]
pub enum RealtimeClipAudio {
    /// `< 30s` clip stored fully in RAM for lock-free O(1) random access.
    Ram(Arc<Vec<f32>>),
    /// `>= 30s` clip fed by a background I/O prefetch thread via a lock-free `rtrb` ring buffer.
    Stream(Consumer<f32>),
}

/// Prepared audio clip slot sent over the lock-free `rtrb` command queue.
#[derive(Debug)]
pub struct RealtimeTrackClip {
    pub start_sample: u64,
    pub play_len_samples: u64,
    pub trim_start_samples: u64,
    pub single_len_samples: u64,
    pub gain_l: f32,
    pub gain_r: f32,
    pub fade_in_samples: u64,
    pub fade_out_samples: u64,
    pub audio: RealtimeClipAudio,
}

/// Lock-free commands sent from the control/UI thread to the real-time audio kernel.
#[derive(Debug)]
pub enum AudioCommand {
    Play,
    Pause,
    SeekSample(u64),
    SetMasterVolume(f32),
    SetTrack {
        slot: usize,
        clip: Option<RealtimeTrackClip>,
    },
    ClearTracks,
    /// Triggers a scrubbing grain at `start_sample` reading from RAM tracks.
    ScrubAtSample {
        start_sample: u64,
        grain_samples: u64,
        fade_samples: u64,
    },
    /// Triggers a scrubbing grain with pre-mixed PCM (supports `>= 30s` streaming tracks
    /// without performing any file I/O inside the audio callback).
    ScrubPreparedGrain {
        samples_stereo: Arc<Vec<f32>>,
        grain_samples: u64,
        fade_samples: u64,
    },
}

/// Retired heap-owning payloads returned from the audio thread to the control thread for dropping.
#[derive(Debug)]
pub enum RetiredResource {
    Clip(RealtimeTrackClip),
    GrainBuffer(Arc<Vec<f32>>),
}

#[derive(Debug)]
enum GrainSource {
    FromTracks { start_sample: u64 },
    Prepared(Arc<Vec<f32>>),
}

#[derive(Debug)]
struct ScrubGrainSlot {
    active: bool,
    source: Option<GrainSource>,
    pos: u64,
    len: u64,
    fade_len: u64,
    /// When `true`, this slot is crossfading out early because a newer grain was triggered.
    early_fade_out: bool,
    early_pos: u64,
    early_len: u64,
    /// Envelope gain captured at the exact frame the early fade-out began (continuity).
    early_start_gain: f32,
}

impl Default for ScrubGrainSlot {
    fn default() -> Self {
        Self {
            active: false,
            source: None,
            pos: 0,
            len: 0,
            fade_len: 0,
            early_fade_out: false,
            early_pos: 0,
            early_len: 0,
            early_start_gain: 1.0,
        }
    }
}

impl ScrubGrainSlot {
    #[inline]
    fn current_envelope(&self) -> f32 {
        if !self.active || self.pos >= self.len {
            return 0.0;
        }
        let base_env = if self.pos < self.fade_len {
            hann_fade_in_gain(self.pos, self.fade_len)
        } else {
            let fade_out_start = self.len.saturating_sub(self.fade_len);
            if self.pos >= fade_out_start {
                hann_fade_out_gain(self.pos - fade_out_start, self.fade_len)
            } else {
                1.0
            }
        };

        if self.early_fade_out {
            self.early_start_gain * hann_fade_out_gain(self.early_pos, self.early_len)
        } else {
            base_env
        }
    }
}

/// Lock-free, zero-allocation real-time audio rendering kernel.
///
/// Used directly inside the `cpal` output callback and directly in headless unit tests.
pub struct AudioRenderKernel {
    sample_rate: u32,
    current_sample: Arc<AtomicU64>,
    playing: bool,
    master_volume: f32,
    cmd_rx: Consumer<AudioCommand>,
    retired_tx: Producer<RetiredResource>,
    tracks: Vec<Option<RealtimeTrackClip>>,
    grains: [ScrubGrainSlot; 2],
    active_grain_idx: usize,
}

impl AudioRenderKernel {
    /// Creates a new render kernel with pre-allocated track slots.
    pub fn new(
        sample_rate: u32,
        current_sample: Arc<AtomicU64>,
        cmd_rx: Consumer<AudioCommand>,
        retired_tx: Producer<RetiredResource>,
    ) -> Self {
        let mut tracks = Vec::with_capacity(MAX_REALTIME_TRACKS);
        for _ in 0..MAX_REALTIME_TRACKS {
            tracks.push(None);
        }
        Self {
            sample_rate: sample_rate.max(1),
            current_sample,
            playing: false,
            master_volume: 1.0,
            cmd_rx,
            retired_tx,
            tracks,
            grains: [ScrubGrainSlot::default(), ScrubGrainSlot::default()],
            active_grain_idx: 0,
        }
    }

    /// Processes all pending lock-free commands and renders `frames` stereo `f32` frames into `out_stereo`.
    ///
    /// **Real-time invariants:** zero heap allocations, zero locks, zero I/O, zero `Arc` drops.
    pub fn process_stereo_f32(&mut self, out_stereo: &mut [f32]) {
        self.drain_commands();

        let frames = out_stereo.len() / 2;
        out_stereo[..frames * 2].fill(0.0);

        if self.playing {
            let start_sample = self.current_sample.load(Ordering::Relaxed);
            for i in 0..frames {
                let abs_sample = start_sample + i as u64;
                let (l, r) = self.sample_tracks_at(abs_sample, true);
                out_stereo[i * 2] += l;
                out_stereo[i * 2 + 1] += r;
            }
            self.current_sample
                .store(start_sample + frames as u64, Ordering::Relaxed);
        } else {
            // Drain any stale samples from streaming ring buffers only when seeking; when paused
            // we render active scrubbing grains.
            self.render_scrub_grains(out_stereo, frames);
        }

        if (self.master_volume - 1.0).abs() > f32::EPSILON {
            for s in &mut out_stereo[..frames * 2] {
                *s *= self.master_volume;
            }
        }
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                AudioCommand::Play => {
                    self.playing = true;
                    self.clear_grains();
                }
                AudioCommand::Pause => {
                    self.playing = false;
                }
                AudioCommand::SeekSample(s) => {
                    self.current_sample.store(s, Ordering::Relaxed);
                    // Discard buffered streaming samples so the prefetch thread repopulates from `s`.
                    for slot in self.tracks.iter_mut().flatten() {
                        if let RealtimeClipAudio::Stream(consumer) = &mut slot.audio {
                            let avail = consumer.slots();
                            if avail > 0 {
                                if let Ok(chunk) = consumer.read_chunk(avail) {
                                    chunk.commit_all();
                                }
                            }
                        }
                    }
                }
                AudioCommand::SetMasterVolume(vol) => {
                    self.master_volume = if vol.is_finite() { vol.max(0.0) } else { 1.0 };
                }
                AudioCommand::SetTrack { slot, clip } => {
                    if slot < self.tracks.len() {
                        if let Some(old) = self.tracks[slot].take() {
                            let _ = self.retired_tx.push(RetiredResource::Clip(old));
                        }
                        self.tracks[slot] = clip;
                    } else if let Some(c) = clip {
                        let _ = self.retired_tx.push(RetiredResource::Clip(c));
                    }
                }
                AudioCommand::ClearTracks => {
                    for slot in &mut self.tracks {
                        if let Some(old) = slot.take() {
                            let _ = self.retired_tx.push(RetiredResource::Clip(old));
                        }
                    }
                }
                AudioCommand::ScrubAtSample {
                    start_sample,
                    grain_samples,
                    fade_samples,
                } => {
                    self.trigger_grain(
                        GrainSource::FromTracks { start_sample },
                        grain_samples,
                        fade_samples,
                    );
                }
                AudioCommand::ScrubPreparedGrain {
                    samples_stereo,
                    grain_samples,
                    fade_samples,
                } => {
                    self.trigger_grain(
                        GrainSource::Prepared(samples_stereo),
                        grain_samples,
                        fade_samples,
                    );
                }
            }
        }
    }

    fn retire_grain_slot(&mut self, idx: usize) {
        let slot = &mut self.grains[idx];
        slot.active = false;
        if let Some(GrainSource::Prepared(buf)) = slot.source.take() {
            let _ = self.retired_tx.push(RetiredResource::GrainBuffer(buf));
        }
    }

    fn clear_grains(&mut self) {
        self.retire_grain_slot(0);
        self.retire_grain_slot(1);
    }

    fn trigger_grain(&mut self, source: GrainSource, grain_samples: u64, fade_samples: u64) {
        let len = grain_samples.max(2);
        let fade_len = fade_samples.max(1).min(len / 2);

        // If the currently active grain hasn't finished yet, transition it to an early 3 ms
        // Hann fade-out starting from its instantaneous envelope for zero-click crossfade.
        let prev_idx = self.active_grain_idx;
        if self.grains[prev_idx].active && self.grains[prev_idx].pos < self.grains[prev_idx].len {
            let start_gain = self.grains[prev_idx].current_envelope();
            let prev = &mut self.grains[prev_idx];
            prev.early_fade_out = true;
            prev.early_pos = 0;
            prev.early_len = fade_len;
            prev.early_start_gain = start_gain;
        }

        let next_idx = 1 - prev_idx;
        self.retire_grain_slot(next_idx);
        self.grains[next_idx] = ScrubGrainSlot {
            active: true,
            source: Some(source),
            pos: 0,
            len,
            fade_len,
            early_fade_out: false,
            early_pos: 0,
            early_len: 0,
            early_start_gain: 1.0,
        };
        self.active_grain_idx = next_idx;
    }

    fn render_scrub_grains(&mut self, out_stereo: &mut [f32], frames: usize) {
        for i in 0..frames {
            let mut sum_l = 0.0_f32;
            let mut sum_r = 0.0_f32;

            for slot_idx in 0..2 {
                if !self.grains[slot_idx].active {
                    continue;
                }
                let pos = self.grains[slot_idx].pos;
                let len = self.grains[slot_idx].len;
                let early = self.grains[slot_idx].early_fade_out;
                let early_pos = self.grains[slot_idx].early_pos;
                let early_len = self.grains[slot_idx].early_len;

                if pos >= len || (early && early_pos >= early_len) {
                    self.retire_grain_slot(slot_idx);
                    continue;
                }

                let env = self.grains[slot_idx].current_envelope();
                let (sl, sr) = match &self.grains[slot_idx].source {
                    Some(GrainSource::FromTracks { start_sample }) => {
                        let abs_s = start_sample + pos;
                        self.sample_tracks_at(abs_s, false)
                    }
                    Some(GrainSource::Prepared(buf)) => {
                        let idx = (pos as usize) * 2;
                        if idx + 1 < buf.len() {
                            (buf[idx], buf[idx + 1])
                        } else {
                            (0.0, 0.0)
                        }
                    }
                    None => (0.0, 0.0),
                };

                sum_l += sl * env;
                sum_r += sr * env;

                self.grains[slot_idx].pos += 1;
                if early {
                    self.grains[slot_idx].early_pos += 1;
                }

                if self.grains[slot_idx].pos >= len
                    || (early && self.grains[slot_idx].early_pos >= early_len)
                {
                    self.retire_grain_slot(slot_idx);
                }
            }

            out_stereo[i * 2] += sum_l;
            out_stereo[i * 2 + 1] += sum_r;
        }
    }

    /// Samples all active tracks at `abs_sample` without allocating or locking.
    fn sample_tracks_at(&mut self, abs_sample: u64, consume_streams: bool) -> (f32, f32) {
        let mut sum_l = 0.0_f32;
        let mut sum_r = 0.0_f32;

        for slot in self.tracks.iter_mut().flatten() {
            if abs_sample < slot.start_sample {
                continue;
            }
            let rel = abs_sample - slot.start_sample;
            if rel >= slot.play_len_samples {
                continue;
            }

            let env = fade_envelope(
                rel,
                slot.play_len_samples,
                slot.fade_in_samples,
                slot.fade_out_samples,
            );

            let (sl, sr) = match &mut slot.audio {
                RealtimeClipAudio::Ram(buf) => {
                    if slot.single_len_samples == 0 {
                        (0.0, 0.0)
                    } else {
                        let offset = rel % slot.single_len_samples;
                        let frame_idx = (slot.trim_start_samples + offset) as usize;
                        let sample_idx = frame_idx * 2;
                        if sample_idx + 1 < buf.len() {
                            (buf[sample_idx], buf[sample_idx + 1])
                        } else {
                            (0.0, 0.0)
                        }
                    }
                }
                RealtimeClipAudio::Stream(consumer) => {
                    if consume_streams {
                        let l = consumer.pop().unwrap_or(0.0);
                        let r = consumer.pop().unwrap_or(0.0);
                        (l, r)
                    } else {
                        (0.0, 0.0)
                    }
                }
            };

            sum_l += sl * slot.gain_l * env;
            sum_r += sr * slot.gain_r * env;
        }

        (sum_l, sum_r)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }
}

struct StreamingFeeder {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for StreamingFeeder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Real-time audio engine (Spike B) owning the `cpal 0.18` output stream (when available),
/// `rtrb 0.4` SPSC command queue, `Arc<AtomicU64>` master clock, and click-free scrubbing.
pub struct AudioEngine {
    sample_rate: u32,
    fps: FrameRate,
    current_sample: Arc<AtomicU64>,
    cmd_tx: Producer<AudioCommand>,
    retired_rx: Consumer<RetiredResource>,
    _stream: Option<Stream>,
    has_device: bool,
    loaded_sources: Vec<(TimelineAudioClip, Arc<dyn AudioSource>)>,
    feeders: Vec<StreamingFeeder>,
    /// Retained headless kernel when running without an audio hardware device (e.g. headless CI).
    headless_kernel: Option<AudioRenderKernel>,
}

impl AudioEngine {
    /// Starts the real-time audio engine, gracefully falling back to headless mode if no audio
    /// output device is available (e.g. headless CI environments).
    pub fn start_or_headless(settings: &StageSettings) -> Self {
        match Self::try_start(settings) {
            Ok(engine) => engine,
            Err(err) => {
                warn!("starting AudioEngine in headless mode: {err}");
                Self::headless(settings)
            }
        }
    }

    /// Starts the real-time audio engine requiring an active `cpal` output device.
    pub fn try_start(settings: &StageSettings) -> AudioResult<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(AudioError::NoOutputDevice)?;

        let supported_config = select_output_config(&device, settings.audio_sample_rate)?;
        let dev_rate = supported_config.sample_rate();
        let dev_channels = supported_config.channels() as usize;
        let sample_format = supported_config.sample_format();
        let stream_config: StreamConfig = supported_config.config();

        let project_rate = settings.audio_sample_rate.max(1);
        let current_sample = Arc::new(AtomicU64::new(0));
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(CMD_QUEUE_CAPACITY);
        let (retired_tx, retired_rx) = RingBuffer::<RetiredResource>::new(RETIRED_QUEUE_CAPACITY);

        let mut kernel = AudioRenderKernel::new(
            project_rate,
            Arc::clone(&current_sample),
            cmd_rx,
            retired_tx,
        );

        let stream = build_cpal_stream(
            &device,
            stream_config,
            sample_format,
            dev_rate,
            dev_channels,
            project_rate,
            move |out_stereo| kernel.process_stereo_f32(out_stereo),
        )?;

        stream
            .play()
            .map_err(|err| AudioError::Device(format!("failed to start audio stream: {err}")))?;

        Ok(Self {
            sample_rate: project_rate,
            fps: settings.fps,
            current_sample,
            cmd_tx,
            retired_rx,
            _stream: Some(stream),
            has_device: true,
            loaded_sources: Vec::new(),
            feeders: Vec::new(),
            headless_kernel: None,
        })
    }

    /// Creates a headless [`AudioEngine`] with no hardware stream (for deterministic tests/CI).
    pub fn headless(settings: &StageSettings) -> Self {
        let project_rate = settings.audio_sample_rate.max(1);
        let current_sample = Arc::new(AtomicU64::new(0));
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(CMD_QUEUE_CAPACITY);
        let (retired_tx, retired_rx) = RingBuffer::<RetiredResource>::new(RETIRED_QUEUE_CAPACITY);

        let kernel = AudioRenderKernel::new(
            project_rate,
            Arc::clone(&current_sample),
            cmd_rx,
            retired_tx,
        );

        Self {
            sample_rate: project_rate,
            fps: settings.fps,
            current_sample,
            cmd_tx,
            retired_rx,
            _stream: None,
            has_device: false,
            loaded_sources: Vec::new(),
            feeders: Vec::new(),
            headless_kernel: Some(kernel),
        }
    }

    /// Returns `true` if a hardware `cpal` output stream is active.
    pub fn has_audio_device(&self) -> bool {
        self.has_device
    }

    /// Returns a handle to the `Arc<AtomicU64>` master sample clock updated by the audio thread.
    pub fn current_sample_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.current_sample)
    }

    /// Returns the current playback sample position on the master clock.
    pub fn current_sample(&self) -> u64 {
        self.current_sample.load(Ordering::Relaxed)
    }

    /// Returns the current frame derived from the master clock.
    pub fn current_frame(&self) -> u32 {
        self.fps
            .sample_to_frame(self.current_sample(), self.sample_rate)
    }

    /// Starts real-time playback from the current master clock sample.
    pub fn play(&mut self) -> AudioResult<()> {
        self.reclaim_retired();
        self.send_cmd(AudioCommand::Play)
    }

    /// Pauses real-time playback.
    pub fn pause(&mut self) -> AudioResult<()> {
        self.reclaim_retired();
        self.send_cmd(AudioCommand::Pause)
    }

    /// Seeks the master clock to `sample`.
    pub fn seek_sample(&mut self, sample: u64) -> AudioResult<()> {
        self.reclaim_retired();
        self.current_sample.store(sample, Ordering::Relaxed);
        self.send_cmd(AudioCommand::SeekSample(sample))
    }

    /// Seeks the master clock to `frame`.
    pub fn seek_frame(&mut self, frame: u32) -> AudioResult<()> {
        let sample = self.fps.frame_to_sample(frame, self.sample_rate);
        self.seek_sample(sample)
    }

    /// Sets the master output gain (`1.0` = unity).
    pub fn set_master_volume(&mut self, volume: f32) -> AudioResult<()> {
        self.reclaim_retired();
        self.send_cmd(AudioCommand::SetMasterVolume(volume))
    }

    /// Triggers click-free scrubbing audio at `frame` (audit A-04).
    ///
    /// Plays a window of `max(45 ms, 1/FPS)` with 3 ms Hann fade-in/fade-out and smoothly
    /// crossfades if another grain is already playing.
    pub fn scrub_frame(&mut self, frame: u32) -> AudioResult<()> {
        self.reclaim_retired();
        let start_sample = self.fps.frame_to_sample(frame, self.sample_rate);
        self.current_sample.store(start_sample, Ordering::Relaxed);

        let grain_samples = scrub_grain_samples(self.sample_rate, self.fps);
        let fade_samples = scrub_fade_samples(self.sample_rate, grain_samples);

        let has_streaming = self
            .loaded_sources
            .iter()
            .any(|(_, src)| src.is_streaming());

        if has_streaming {
            // Pre-mix the tiny grain window on the control thread so the audio callback
            // never touches disk or Mutex.
            let grain_buf = self.mix_grain_window_on_control_thread(start_sample, grain_samples);
            self.send_cmd(AudioCommand::ScrubPreparedGrain {
                samples_stereo: Arc::new(grain_buf),
                grain_samples,
                fade_samples,
            })
        } else {
            self.send_cmd(AudioCommand::ScrubAtSample {
                start_sample,
                grain_samples,
                fade_samples,
            })
        }
    }

    /// Loads timeline clips into the real-time engine, spawning background I/O feeders for
    /// `>= 30s` streaming clips and passing `Arc<Vec<f32>>` directly for `< 30s` RAM clips.
    pub fn set_clips(
        &mut self,
        clips: &[(TimelineAudioClip, Arc<dyn AudioSource>)],
    ) -> AudioResult<()> {
        self.reclaim_retired();
        self.feeders.clear();
        self.loaded_sources.clear();
        self.send_cmd(AudioCommand::ClearTracks)?;

        for (slot, (clip, source)) in clips.iter().take(MAX_REALTIME_TRACKS).enumerate() {
            if clip.placement.sync_mode == AudioSyncMode::Stop {
                continue;
            }
            let asset_frames = source.total_frames();
            let trim_start = clip.placement.trim_start_samples.min(asset_frames);
            let trim_end = clip
                .placement
                .trim_end_samples
                .unwrap_or(asset_frames)
                .min(asset_frames);
            if trim_end <= trim_start {
                continue;
            }
            let single_len = trim_end - trim_start;
            let total_plays = (clip.placement.loop_count as u64).saturating_add(1);
            let start_sample = self
                .fps
                .frame_to_sample(clip.start_frame, self.sample_rate);
            let mut play_len_samples = single_len.saturating_mul(total_plays);
            if clip.placement.sync_mode == AudioSyncMode::Stream {
                if let Some(span) = clip.span_frames {
                    let end_sample = self.fps.frame_to_sample(
                        clip.start_frame.saturating_add(span),
                        self.sample_rate,
                    );
                    play_len_samples = play_len_samples.min(end_sample.saturating_sub(start_sample));
                }
            }

            let gain = db_to_linear(clip.placement.volume_db);
            let (pl, pr) = pan_gains(clip.placement.pan);

            let audio = if let Some(ram) = source.as_ram_samples() {
                RealtimeClipAudio::Ram(Arc::clone(ram))
            } else {
                let (prod, cons) = RingBuffer::<f32>::new(STREAM_PREFETCH_FRAMES * 2);
                let feeder = spawn_streaming_feeder(
                    Arc::clone(source),
                    Arc::clone(&self.current_sample),
                    start_sample,
                    play_len_samples,
                    trim_start,
                    single_len,
                    prod,
                );
                self.feeders.push(feeder);
                RealtimeClipAudio::Stream(cons)
            };

            self.loaded_sources
                .push((clip.clone(), Arc::clone(source)));
            self.send_cmd(AudioCommand::SetTrack {
                slot,
                clip: Some(RealtimeTrackClip {
                    start_sample,
                    play_len_samples,
                    trim_start_samples: trim_start,
                    single_len_samples: single_len,
                    gain_l: gain * pl,
                    gain_r: gain * pr,
                    fade_in_samples: clip.placement.fade_in_samples,
                    fade_out_samples: clip.placement.fade_out_samples,
                    audio,
                }),
            })?;
        }

        Ok(())
    }

    /// Pumps the headless render kernel (only used when running in headless mode for tests).
    pub fn render_headless_block(&mut self, out_stereo: &mut [f32]) -> bool {
        if let Some(kernel) = self.headless_kernel.as_mut() {
            kernel.process_stereo_f32(out_stereo);
            self.reclaim_retired();
            true
        } else {
            false
        }
    }

    fn mix_grain_window_on_control_thread(
        &self,
        start_sample: u64,
        grain_samples: u64,
    ) -> Vec<f32> {
        let n = grain_samples as usize;
        let mut mixed = vec![0.0_f32; n * 2];
        let mut scratch = vec![0.0_f32; n * 2];

        for (clip, source) in &self.loaded_sources {
            if clip.placement.sync_mode == AudioSyncMode::Stop {
                continue;
            }
            let clip_start = self
                .fps
                .frame_to_sample(clip.start_frame, self.sample_rate);
            let asset_frames = source.total_frames();
            let trim_start = clip.placement.trim_start_samples.min(asset_frames);
            let trim_end = clip
                .placement
                .trim_end_samples
                .unwrap_or(asset_frames)
                .min(asset_frames);
            if trim_end <= trim_start {
                continue;
            }
            let single_len = trim_end - trim_start;
            let total_plays = (clip.placement.loop_count as u64).saturating_add(1);
            let mut play_len = single_len.saturating_mul(total_plays);
            if clip.placement.sync_mode == AudioSyncMode::Stream {
                if let Some(span) = clip.span_frames {
                    let end_s = self
                        .fps
                        .frame_to_sample(clip.start_frame.saturating_add(span), self.sample_rate);
                    play_len = play_len.min(end_s.saturating_sub(clip_start));
                }
            }

            let gain = db_to_linear(clip.placement.volume_db);
            let (pl, pr) = pan_gains(clip.placement.pan);
            let ch = source.channels().max(1) as usize;

            for i in 0..n {
                let abs_s = start_sample + i as u64;
                if abs_s < clip_start {
                    continue;
                }
                let rel = abs_s - clip_start;
                if rel >= play_len {
                    continue;
                }
                let src_frame = trim_start + (rel % single_len);
                if source.read_frames(src_frame, &mut scratch[..ch]) > 0 {
                    let env = fade_envelope(
                        rel,
                        play_len,
                        clip.placement.fade_in_samples,
                        clip.placement.fade_out_samples,
                    );
                    let (sl, sr) = if ch >= 2 {
                        (scratch[0], scratch[1])
                    } else {
                        (scratch[0], scratch[0])
                    };
                    mixed[i * 2] += sl * gain * pl * env;
                    mixed[i * 2 + 1] += sr * gain * pr * env;
                }
            }
        }
        mixed
    }

    fn send_cmd(&mut self, cmd: AudioCommand) -> AudioResult<()> {
        self.cmd_tx
            .push(cmd)
            .map_err(|_| AudioError::Device("audio command queue full".to_string()))
    }

    fn reclaim_retired(&mut self) {
        while let Ok(retired) = self.retired_rx.pop() {
            drop(retired);
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.feeders.clear();
        self.reclaim_retired();
    }
}

fn spawn_streaming_feeder(
    source: Arc<dyn AudioSource>,
    clock: Arc<AtomicU64>,
    start_sample: u64,
    play_len_samples: u64,
    trim_start_samples: u64,
    single_len_samples: u64,
    mut prod: Producer<f32>,
) -> StreamingFeeder {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        const CHUNK_FRAMES: usize = 1024;
        let ch = source.channels().max(1) as usize;
        let mut scratch = vec![0.0_f32; CHUNK_FRAMES * ch];
        let mut feed_cursor = clock.load(Ordering::Relaxed);

        while !stop_flag.load(Ordering::Relaxed) {
            let clk = clock.load(Ordering::Relaxed);
            // If playhead jumped far away from feeder cursor, resync feeder cursor.
            if clk.abs_diff(feed_cursor) > STREAM_PREFETCH_FRAMES as u64 {
                feed_cursor = clk;
            }

            let free_frames = prod.slots() / 2;
            if free_frames < CHUNK_FRAMES {
                thread::sleep(Duration::from_millis(5));
                continue;
            }

            if feed_cursor < start_sample {
                let gap = (start_sample - feed_cursor).min(CHUNK_FRAMES as u64) as usize;
                if let Ok(mut chunk) = prod.write_chunk(gap * 2) {
                    let (s0, s1) = chunk.as_mut_slices();
                    s0.fill(0.0);
                    s1.fill(0.0);
                    chunk.commit_all();
                    feed_cursor += gap as u64;
                }
                continue;
            }

            let rel = feed_cursor - start_sample;
            if rel >= play_len_samples {
                thread::sleep(Duration::from_millis(10));
                continue;
            }

            let offset = rel % single_len_samples;
            let req = ((single_len_samples - offset).min(play_len_samples - rel) as usize)
                .min(CHUNK_FRAMES);
            let read_frames = source.read_frames(trim_start_samples + offset, &mut scratch[..req * ch]);
            if read_frames == 0 {
                thread::sleep(Duration::from_millis(10));
                continue;
            }

            if let Ok(mut chunk) = prod.write_chunk(read_frames * 2) {
                let (s0, s1) = chunk.as_mut_slices();
                for i in 0..read_frames {
                    let (sl, sr) = if ch >= 2 {
                        (scratch[i * ch], scratch[i * ch + 1])
                    } else {
                        (scratch[i], scratch[i])
                    };
                    let l_idx = i * 2;
                    if l_idx < s0.len() {
                        s0[l_idx] = sl;
                    } else {
                        s1[l_idx - s0.len()] = sl;
                    }
                    let r_idx = i * 2 + 1;
                    if r_idx < s0.len() {
                        s0[r_idx] = sr;
                    } else {
                        s1[r_idx - s0.len()] = sr;
                    }
                }
                chunk.commit_all();
                feed_cursor += read_frames as u64;
            }
        }
    });

    StreamingFeeder {
        stop,
        handle: Some(handle),
    }
}

fn select_output_config(
    device: &cpal::Device,
    preferred_rate: u32,
) -> AudioResult<cpal::SupportedStreamConfig> {
    if let Ok(configs) = device.supported_output_configs() {
        let mut best = None;
        for range in configs {
            if range.channels() == 2
                && range.sample_format() == SampleFormat::F32
                && range.min_sample_rate() <= preferred_rate
                && range.max_sample_rate() >= preferred_rate
            {
                best = Some(range.with_sample_rate(preferred_rate));
                break;
            }
        }
        if let Some(cfg) = best {
            return Ok(cfg);
        }
    }

    device
        .default_output_config()
        .map_err(|err| AudioError::Device(format!("no supported output config: {err}")))
}

fn build_cpal_stream<F>(
    device: &cpal::Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    dev_rate: u32,
    dev_channels: usize,
    project_rate: u32,
    mut render_stereo: F,
) -> AudioResult<Stream>
where
    F: FnMut(&mut [f32]) + Send + 'static,
{
    let err_fn = |err| {
        warn!("cpal output stream error: {err}");
    };

    match sample_format {
        SampleFormat::F32 => build_typed_stream::<f32, _>(
            device,
            config,
            dev_rate,
            dev_channels,
            project_rate,
            render_stereo,
            err_fn,
        ),
        SampleFormat::I16 => build_typed_stream::<i16, _>(
            device,
            config,
            dev_rate,
            dev_channels,
            project_rate,
            render_stereo,
            err_fn,
        ),
        SampleFormat::U16 => build_typed_stream::<u16, _>(
            device,
            config,
            dev_rate,
            dev_channels,
            project_rate,
            render_stereo,
            err_fn,
        ),
        other => {
            // Still try f32 fallback if supported, otherwise report unsupported format.
            let _ = &mut render_stereo;
            Err(AudioError::Device(format!(
                "unsupported output sample format: {other:?}"
            )))
        }
    }
}

fn build_typed_stream<T, F>(
    device: &cpal::Device,
    config: StreamConfig,
    dev_rate: u32,
    dev_channels: usize,
    project_rate: u32,
    mut render_stereo: F,
    err_fn: fn(cpal::Error),
) -> AudioResult<Stream>
where
    T: cpal::SizedSample + FromSample<f32>,
    F: FnMut(&mut [f32]) + Send + 'static,
{
    // Pre-allocated scratch buffers so the callback performs zero allocations.
    let mut stereo_scratch = vec![0.0_f32; (CALLBACK_SCRATCH_FRAMES + 1) * 2];
    let mut resample_scratch = vec![0.0_f32; CALLBACK_SCRATCH_FRAMES * 2];
    let rate_ratio = project_rate as f64 / dev_rate.max(1) as f64;
    let mut phase = 0.0_f64;
    let mut last_frame = [0.0_f32; 2];

    device
        .build_output_stream(
            config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                let ch = dev_channels.max(1);
                let total_dev_frames = data.len() / ch;
                let max_dev_chunk = ((CALLBACK_SCRATCH_FRAMES as f64 / rate_ratio.max(1.0)).floor()
                    as usize)
                    .clamp(1, CALLBACK_SCRATCH_FRAMES);
                let mut offset = 0;

                while offset < total_dev_frames {
                    let chunk_dev_frames = (total_dev_frames - offset).min(max_dev_chunk);

                    if dev_rate == project_rate {
                        let buf = &mut stereo_scratch[..chunk_dev_frames * 2];
                        render_stereo(buf);
                        write_stereo_to_device(
                            buf,
                            &mut data[offset * ch..(offset + chunk_dev_frames) * ch],
                            ch,
                        );
                    } else {
                        let total_advance = phase + chunk_dev_frames as f64 * rate_ratio;
                        let consume = (total_advance.floor() as usize).min(CALLBACK_SCRATCH_FRAMES);

                        stereo_scratch[0] = last_frame[0];
                        stereo_scratch[1] = last_frame[1];
                        if consume > 0 {
                            render_stereo(&mut stereo_scratch[2..(consume + 1) * 2]);
                        }

                        let dst_buf = &mut resample_scratch[..chunk_dev_frames * 2];
                        for i in 0..chunk_dev_frames {
                            let pos = phase + i as f64 * rate_ratio;
                            let idx = (pos.floor() as usize).min(consume);
                            let next = (idx + 1).min(consume);
                            let t = (pos - idx as f64) as f32;
                            dst_buf[i * 2] = stereo_scratch[idx * 2]
                                + (stereo_scratch[next * 2] - stereo_scratch[idx * 2]) * t;
                            dst_buf[i * 2 + 1] = stereo_scratch[idx * 2 + 1]
                                + (stereo_scratch[next * 2 + 1] - stereo_scratch[idx * 2 + 1]) * t;
                        }

                        last_frame = [stereo_scratch[consume * 2], stereo_scratch[consume * 2 + 1]];
                        phase = (total_advance - consume as f64).clamp(0.0, 0.999_999_999);

                        write_stereo_to_device(
                            dst_buf,
                            &mut data[offset * ch..(offset + chunk_dev_frames) * ch],
                            ch,
                        );
                    }

                    offset += chunk_dev_frames;
                }
            },
            err_fn,
            None,
        )
        .map_err(|err| AudioError::Device(format!("failed to build output stream: {err}")))
}

#[inline]
fn write_stereo_to_device<T: FromSample<f32>>(
    stereo_src: &[f32],
    dev_dst: &mut [T],
    dev_channels: usize,
) {
    let frames = stereo_src.len() / 2;
    match dev_channels {
        1 => {
            for i in 0..frames {
                let mono = ((stereo_src[i * 2] + stereo_src[i * 2 + 1]) * 0.5).clamp(-1.0, 1.0);
                dev_dst[i] = T::from_sample_(mono);
            }
        }
        2 => {
            for i in 0..frames {
                dev_dst[i * 2] = T::from_sample_(stereo_src[i * 2].clamp(-1.0, 1.0));
                dev_dst[i * 2 + 1] = T::from_sample_(stereo_src[i * 2 + 1].clamp(-1.0, 1.0));
            }
        }
        ch => {
            for i in 0..frames {
                let base = i * ch;
                dev_dst[base] = T::from_sample_(stereo_src[i * 2].clamp(-1.0, 1.0));
                dev_dst[base + 1] = T::from_sample_(stereo_src[i * 2 + 1].clamp(-1.0, 1.0));
                for c in 2..ch {
                    dev_dst[base + c] = T::from_sample_(0.0);
                }
            }
        }
    }
}
