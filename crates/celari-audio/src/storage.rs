use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::io::MediaSource;

use crate::decoder::{
    DecodedAudio, StreamingStereoResampler, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
    open_format_and_decoder, push_downmixed_stereo, resample_stereo_f32,
};
use crate::error::{AudioError, AudioResult};

/// Clips shorter than 30 seconds are stored fully in RAM (`Arc<Vec<f32>>`);
/// clips `>= 30s` use chunked disk-backed PCM streaming (audit A-03).
pub const STREAMING_THRESHOLD_SECS: u64 = 30;

/// Block size in stereo frames for chunked disk reads (4096 frames = 32 KiB per block).
pub const STREAM_BLOCK_FRAMES: usize = 4096;

/// Maximum number of cached blocks kept in RAM per streaming clip (16 * 32 KiB = 512 KiB).
const MAX_CACHED_BLOCKS: usize = 16;

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Abstraction over RAM-resident (`< 30s`) and disk-backed streaming (`>= 30s`) stereo PCM sources.
pub trait AudioSource: Send + Sync {
    /// Sample rate in Hz (canonically `48_000`).
    fn sample_rate(&self) -> u32;

    /// Channel count (canonically `2` stereo interleaved).
    fn channels(&self) -> u16;

    /// Total number of audio frames in this source.
    fn total_frames(&self) -> u64;

    /// Reads stereo interleaved `f32` frames starting at `start_frame` into `dst_interleaved`.
    ///
    /// Returns the number of frames actually read (up to `dst_interleaved.len() / channels`).
    /// Any remaining space in `dst_interleaved` beyond the read frames is left untouched.
    fn read_frames(&self, start_frame: u64, dst_interleaved: &mut [f32]) -> usize;

    /// Returns `true` if backed by a streaming disk cache rather than full RAM storage.
    fn is_streaming(&self) -> bool;

    /// Approximate RAM footprint in bytes held by this source.
    fn estimated_ram_bytes(&self) -> usize;

    /// Returns the backing `Arc<Vec<f32>>` directly if this source is fully RAM-resident.
    fn as_ram_samples(&self) -> Option<&Arc<Vec<f32>>> {
        None
    }
}

/// Full-RAM storage for short clips (`< 30s`), enabling O(1) lock-free access on the audio thread.
#[derive(Debug, Clone)]
pub struct RamAudioSource {
    sample_rate: u32,
    channels: u16,
    total_frames: u64,
    samples: Arc<Vec<f32>>,
}

impl RamAudioSource {
    /// Wraps an already-decoded stereo `f32` buffer in a RAM-backed source.
    pub fn new(sample_rate: u32, channels: u16, samples: Vec<f32>) -> Self {
        let ch = channels.max(1) as usize;
        let total_frames = (samples.len() / ch) as u64;
        Self {
            sample_rate,
            channels,
            total_frames,
            samples: Arc::new(samples),
        }
    }

    /// Returns a shared reference to the backing sample buffer.
    pub fn samples(&self) -> &Arc<Vec<f32>> {
        &self.samples
    }
}

impl AudioSource for RamAudioSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn total_frames(&self) -> u64 {
        self.total_frames
    }

    fn read_frames(&self, start_frame: u64, dst_interleaved: &mut [f32]) -> usize {
        if start_frame >= self.total_frames || dst_interleaved.is_empty() {
            return 0;
        }
        let ch = self.channels.max(1) as usize;
        let max_req_frames = dst_interleaved.len() / ch;
        let avail_frames = (self.total_frames - start_frame) as usize;
        let count = max_req_frames.min(avail_frames);
        if count == 0 {
            return 0;
        }
        let src_start = start_frame as usize * ch;
        let sample_count = count * ch;
        dst_interleaved[..sample_count]
            .copy_from_slice(&self.samples[src_start..src_start + sample_count]);
        count
    }

    fn is_streaming(&self) -> bool {
        false
    }

    fn estimated_ram_bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>()
    }

    fn as_ram_samples(&self) -> Option<&Arc<Vec<f32>>> {
        Some(&self.samples)
    }
}

#[derive(Debug)]
struct CachedBlock {
    block_index: u64,
    samples: Vec<f32>,
}

#[derive(Debug)]
struct BlockReaderState {
    file: File,
    cache: VecDeque<CachedBlock>,
}

/// Disk-backed chunked block reader storing raw little-endian `f32` PCM in a temporary cache file.
///
/// The temporary file is removed automatically when the last `Arc<TempFileAudioSource>` drops.
#[derive(Debug)]
pub struct TempFileAudioSource {
    sample_rate: u32,
    channels: u16,
    total_frames: u64,
    block_frames: usize,
    path: PathBuf,
    state: Mutex<BlockReaderState>,
}

impl TempFileAudioSource {
    /// Creates a temp PCM cache file populated from `samples` (used when an in-memory buffer
    /// exceeds the RAM policy threshold).
    pub fn from_samples(sample_rate: u32, channels: u16, samples: &[f32]) -> AudioResult<Self> {
        let mut writer = TempPcmWriter::create(sample_rate, channels)?;
        writer.write_samples(samples)?;
        writer.finish()
    }

    /// Returns the path to the backing temporary PCM file.
    pub fn temp_path(&self) -> &PathBuf {
        &self.path
    }

    fn read_block_locked(
        state: &mut BlockReaderState,
        block_index: u64,
        total_frames: u64,
        channels: usize,
        block_frames: usize,
    ) -> Option<usize> {
        if let Some(pos) = state
            .cache
            .iter()
            .position(|b| b.block_index == block_index)
        {
            if pos + 1 != state.cache.len() {
                if let Some(blk) = state.cache.remove(pos) {
                    state.cache.push_back(blk);
                }
            }
            return Some(state.cache.len() - 1);
        }

        let block_start_frame = block_index * block_frames as u64;
        if block_start_frame >= total_frames {
            return None;
        }
        let frames_in_block = ((total_frames - block_start_frame) as usize).min(block_frames);
        let sample_count = frames_in_block * channels;
        let byte_offset = block_start_frame * (channels * std::mem::size_of::<f32>()) as u64;

        let mut raw_bytes = vec![0_u8; sample_count * std::mem::size_of::<f32>()];
        if state.file.seek(SeekFrom::Start(byte_offset)).is_err() {
            return None;
        }
        if state.file.read_exact(&mut raw_bytes).is_err() {
            return None;
        }

        let mut samples = Vec::with_capacity(sample_count);
        for chunk in raw_bytes.chunks_exact(4) {
            samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }

        if state.cache.len() >= MAX_CACHED_BLOCKS {
            state.cache.pop_front();
        }
        state.cache.push_back(CachedBlock {
            block_index,
            samples,
        });
        Some(state.cache.len() - 1)
    }
}

impl AudioSource for TempFileAudioSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn total_frames(&self) -> u64 {
        self.total_frames
    }

    fn read_frames(&self, start_frame: u64, dst_interleaved: &mut [f32]) -> usize {
        if start_frame >= self.total_frames || dst_interleaved.is_empty() {
            return 0;
        }
        let ch = self.channels.max(1) as usize;
        let max_req = dst_interleaved.len() / ch;
        let avail = (self.total_frames - start_frame) as usize;
        let mut remaining = max_req.min(avail);
        if remaining == 0 {
            return 0;
        }

        let Ok(mut state) = self.state.lock() else {
            return 0;
        };

        let mut cursor_frame = start_frame;
        let mut dst_frame_offset = 0;

        while remaining > 0 {
            let block_idx = cursor_frame / self.block_frames as u64;
            let in_block = (cursor_frame % self.block_frames as u64) as usize;

            let Some(cache_idx) = Self::read_block_locked(
                &mut state,
                block_idx,
                self.total_frames,
                ch,
                self.block_frames,
            ) else {
                break;
            };

            let block = &state.cache[cache_idx];
            let block_avail_frames = block.samples.len() / ch;
            if in_block >= block_avail_frames {
                break;
            }
            let take = remaining.min(block_avail_frames - in_block);
            let src_start = in_block * ch;
            let dst_start = dst_frame_offset * ch;
            let n_samples = take * ch;

            dst_interleaved[dst_start..dst_start + n_samples]
                .copy_from_slice(&block.samples[src_start..src_start + n_samples]);

            cursor_frame += take as u64;
            dst_frame_offset += take;
            remaining -= take;
        }

        dst_frame_offset
    }

    fn is_streaming(&self) -> bool {
        true
    }

    fn estimated_ram_bytes(&self) -> usize {
        MAX_CACHED_BLOCKS * self.block_frames * self.channels as usize * std::mem::size_of::<f32>()
    }
}

impl Drop for TempFileAudioSource {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Incremental writer used to stream decoded PCM directly into a temporary cache file without
/// holding an entire long clip in RAM.
struct TempPcmWriter {
    sample_rate: u32,
    channels: u16,
    total_frames: u64,
    path: PathBuf,
    writer: Option<BufWriter<File>>,
}

impl TempPcmWriter {
    fn create(sample_rate: u32, channels: u16) -> AudioResult<Self> {
        let id = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("celari-audio-{pid}-{id}.pcm.tmp"));
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)?;

        Ok(Self {
            sample_rate,
            channels,
            total_frames: 0,
            path,
            writer: Some(BufWriter::with_capacity(64 * 1024, file)),
        })
    }

    fn write_samples(&mut self, samples: &[f32]) -> AudioResult<()> {
        let ch = self.channels.max(1) as usize;
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| AudioError::Io(std::io::Error::other("temp pcm writer closed")))?;
        for &s in samples {
            writer.write_all(&s.to_le_bytes())?;
        }
        self.total_frames += (samples.len() / ch) as u64;
        Ok(())
    }

    fn finish(mut self) -> AudioResult<TempFileAudioSource> {
        let mut writer = self
            .writer
            .take()
            .ok_or_else(|| AudioError::Io(std::io::Error::other("temp pcm writer closed")))?;
        writer.flush()?;
        let file = writer
            .into_inner()
            .map_err(|err| AudioError::Io(err.into_error()))?;

        // Defuse drop cleanup on writer by moving path into TempFileAudioSource.
        let path = std::mem::take(&mut self.path);
        Ok(TempFileAudioSource {
            sample_rate: self.sample_rate,
            channels: self.channels,
            total_frames: self.total_frames,
            block_frames: STREAM_BLOCK_FRAMES,
            path,
            state: Mutex::new(BlockReaderState {
                file,
                cache: VecDeque::with_capacity(MAX_CACHED_BLOCKS),
            }),
        })
    }
}

impl Drop for TempPcmWriter {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Returns the default streaming frame threshold (`30s * sample_rate`).
pub fn streaming_threshold_frames(sample_rate: u32) -> u64 {
    STREAMING_THRESHOLD_SECS.saturating_mul(sample_rate as u64)
}

/// Applies the hybrid RAM/Streaming policy to an already-decoded [`DecodedAudio`].
pub fn build_audio_source(decoded: DecodedAudio) -> AudioResult<Arc<dyn AudioSource>> {
    let threshold = streaming_threshold_frames(decoded.sample_rate);
    build_audio_source_with_threshold(decoded, threshold)
}

/// Applies the hybrid RAM/Streaming policy using an explicit frame threshold (useful for tests).
pub fn build_audio_source_with_threshold(
    decoded: DecodedAudio,
    threshold_frames: u64,
) -> AudioResult<Arc<dyn AudioSource>> {
    if decoded.total_frames < threshold_frames {
        Ok(Arc::new(RamAudioSource::new(
            decoded.sample_rate,
            decoded.channels,
            decoded.samples_stereo_f32,
        )))
    } else {
        let src = TempFileAudioSource::from_samples(
            decoded.sample_rate,
            decoded.channels,
            &decoded.samples_stereo_f32,
        )?;
        Ok(Arc::new(src))
    }
}

/// Decodes encoded audio bytes directly into a hybrid RAM (`< 30s`) or streaming disk-backed
/// (`>= 30s`) [`AudioSource`] at `48_000 Hz`.
///
/// For clips that exceed the 30s threshold, decoded PCM chunks are spilled directly to the
/// temporary PCM cache file so full 30-minute episodes never accumulate in RAM.
pub fn load_audio_source_from_bytes(
    bytes: &[u8],
    hint_extension: Option<&str>,
) -> AudioResult<Arc<dyn AudioSource>> {
    let source = Box::new(Cursor::new(bytes.to_vec()));
    load_audio_source_from_media_source(
        source,
        hint_extension,
        TARGET_SAMPLE_RATE,
        streaming_threshold_frames(TARGET_SAMPLE_RATE),
    )
}

/// Streaming-aware decoder into [`AudioSource`] with configurable target rate and threshold.
pub fn load_audio_source_from_media_source(
    source: Box<dyn MediaSource>,
    hint_extension: Option<&str>,
    target_sample_rate: u32,
    threshold_frames: u64,
) -> AudioResult<Arc<dyn AudioSource>> {
    if target_sample_rate == 0 {
        return Err(AudioError::InvalidParameter(
            "target_sample_rate must be > 0".to_string(),
        ));
    }

    let (mut format, track_id, mut decoder, estimated_rate, estimated_frames) =
        open_format_and_decoder(source, hint_extension)?;

    let estimated_target_frames = if let Some(rate) = estimated_rate {
        if rate > 0 {
            ((estimated_frames as u128 * target_sample_rate as u128) / rate as u128) as u64
        } else {
            estimated_frames
        }
    } else {
        estimated_frames
    };

    let mut writer: Option<(TempPcmWriter, Option<StreamingStereoResampler>)> =
        if estimated_target_frames >= threshold_frames {
            Some((
                TempPcmWriter::create(target_sample_rate, TARGET_CHANNELS)?,
                None,
            ))
        } else {
            None
        };

    let mut ram_buf: Vec<f32> = Vec::new();
    let mut chunk_buf: Vec<f32> = Vec::new();
    let mut pkt_interleaved: Vec<f32> = Vec::new();
    let mut detected_rate = estimated_rate;

    // Flush chunks when buffering for streaming so RAM stays small even during decode.
    const STREAM_FLUSH_SAMPLES: usize = 65_536;

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(AudioError::Decode(format!("demux failure: {err}"))),
        };

        while !format.metadata().is_latest() {
            format.metadata().pop();
        }
        if packet.track_id != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(audio_buf) => {
                let spec = audio_buf.spec();
                let ch_count = spec.channels().count();
                let rate = spec.rate();
                if rate > 0 {
                    detected_rate = Some(rate);
                }
                if ch_count == 0 || audio_buf.is_empty() {
                    continue;
                }

                pkt_interleaved.resize(audio_buf.samples_interleaved(), 0.0);
                audio_buf.copy_to_slice_interleaved(&mut pkt_interleaved);

                if let Some((w, resampler_opt)) = writer.as_mut() {
                    push_downmixed_stereo(&pkt_interleaved, ch_count, &mut chunk_buf);
                    if chunk_buf.len() >= STREAM_FLUSH_SAMPLES {
                        let src_rate = detected_rate.unwrap_or(target_sample_rate);
                        let resampler = match resampler_opt {
                            Some(r) => r,
                            None => {
                                *resampler_opt =
                                    Some(StreamingStereoResampler::new(src_rate, target_sample_rate)?);
                                resampler_opt.as_mut().unwrap()
                            }
                        };
                        resampler.push_stereo(&chunk_buf, |out| w.write_samples(out))?;
                        chunk_buf.clear();
                    }
                } else {
                    push_downmixed_stereo(&pkt_interleaved, ch_count, &mut ram_buf);
                    let src_rate = detected_rate.unwrap_or(target_sample_rate);
                    let approx_target_frames = if src_rate > 0 {
                        ((ram_buf.len() / 2) as u128 * target_sample_rate as u128
                            / src_rate as u128) as u64
                    } else {
                        (ram_buf.len() / 2) as u64
                    };
                    if approx_target_frames >= threshold_frames {
                        let mut new_writer =
                            TempPcmWriter::create(target_sample_rate, TARGET_CHANNELS)?;
                        let mut resampler =
                            StreamingStereoResampler::new(src_rate, target_sample_rate)?;
                        resampler.push_stereo(&ram_buf, |out| new_writer.write_samples(out))?;
                        ram_buf.clear();
                        ram_buf.shrink_to_fit();
                        writer = Some((new_writer, Some(resampler)));
                    }
                }
            }
            Err(SymphoniaError::IoError(_)) | Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(AudioError::Decode(format!("codec decode failure: {err}"))),
        }
    }

    let src_rate = detected_rate.unwrap_or(target_sample_rate);

    if let Some((mut w, resampler_opt)) = writer {
        let mut resampler = match resampler_opt {
            Some(r) => r,
            None => StreamingStereoResampler::new(src_rate, target_sample_rate)?,
        };
        if !chunk_buf.is_empty() {
            resampler.push_stereo(&chunk_buf, |out| w.write_samples(out))?;
        }
        resampler.finish(|out| w.write_samples(out))?;
        return Ok(Arc::new(w.finish()?));
    }

    let final_samples = if ram_buf.is_empty() || src_rate == target_sample_rate {
        ram_buf
    } else {
        resample_stereo_f32(&ram_buf, src_rate, target_sample_rate)?
    };
    let total_frames = (final_samples.len() / 2) as u64;
    build_audio_source_with_threshold(
        DecodedAudio {
            sample_rate: target_sample_rate,
            channels: TARGET_CHANNELS,
            samples_stereo_f32: final_samples,
            total_frames,
        },
        threshold_frames,
    )
}
