use std::io::Cursor;

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;

use crate::error::{AudioError, AudioResult};

/// Canonical project audio sample rate (48 kHz).
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

/// Canonical project audio channel count (stereo interleaved).
pub const TARGET_CHANNELS: u16 = 2;

/// Decoded and resampled stereo `f32` interleaved audio buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples_stereo_f32: Vec<f32>,
    pub total_frames: u64,
}

impl DecodedAudio {
    /// Creates an empty `DecodedAudio` at `sample_rate`.
    pub fn empty(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            channels: TARGET_CHANNELS,
            samples_stereo_f32: Vec::new(),
            total_frames: 0,
        }
    }
}

/// Decodes encoded audio bytes (WAV, MP3, OGG Vorbis, FLAC) and resamples to
/// `48_000 Hz` stereo `f32` interleaved.
pub fn decode_bytes(bytes: &[u8], hint_extension: Option<&str>) -> AudioResult<DecodedAudio> {
    decode_bytes_to_rate(bytes, hint_extension, TARGET_SAMPLE_RATE)
}

/// Decodes encoded audio bytes and resamples to `target_sample_rate` stereo `f32` interleaved.
pub fn decode_bytes_to_rate(
    bytes: &[u8],
    hint_extension: Option<&str>,
    target_sample_rate: u32,
) -> AudioResult<DecodedAudio> {
    let source = Box::new(Cursor::new(bytes.to_vec()));
    decode_media_source(source, hint_extension, target_sample_rate)
}

/// Decodes a Symphonia [`MediaSource`] and resamples to `target_sample_rate` stereo `f32` interleaved.
pub fn decode_media_source(
    source: Box<dyn MediaSource>,
    hint_extension: Option<&str>,
    target_sample_rate: u32,
) -> AudioResult<DecodedAudio> {
    if target_sample_rate == 0 {
        return Err(AudioError::InvalidParameter(
            "target_sample_rate must be > 0".to_string(),
        ));
    }

    let (mut format, track_id, mut decoder, estimated_rate, estimated_frames) =
        open_format_and_decoder(source, hint_extension)?;

    let mut stereo_pcm = Vec::with_capacity(estimated_frames.saturating_mul(2) as usize);
    let mut pkt_interleaved: Vec<f32> = Vec::new();
    let mut detected_rate = estimated_rate;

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

                let needed = audio_buf.samples_interleaved();
                pkt_interleaved.resize(needed, 0.0);
                audio_buf.copy_to_slice_interleaved(&mut pkt_interleaved);
                push_downmixed_stereo(&pkt_interleaved, ch_count, &mut stereo_pcm);
            }
            Err(SymphoniaError::IoError(_)) | Err(SymphoniaError::DecodeError(_)) => {
                continue;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(AudioError::Decode(format!("codec decode failure: {err}"))),
        }
    }

    let src_rate = detected_rate.unwrap_or(target_sample_rate);
    if stereo_pcm.is_empty() {
        return Ok(DecodedAudio::empty(target_sample_rate));
    }

    let final_samples = if src_rate == target_sample_rate {
        stereo_pcm
    } else {
        resample_stereo_f32(&stereo_pcm, src_rate, target_sample_rate)?
    };

    let total_frames = (final_samples.len() / TARGET_CHANNELS as usize) as u64;
    Ok(DecodedAudio {
        sample_rate: target_sample_rate,
        channels: TARGET_CHANNELS,
        samples_stereo_f32: final_samples,
        total_frames,
    })
}

/// Opens a Symphonia format reader and audio decoder for the given media source.
pub(crate) fn open_format_and_decoder(
    source: Box<dyn MediaSource>,
    hint_extension: Option<&str>,
) -> AudioResult<(
    Box<dyn FormatReader>,
    u32,
    Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    Option<u32>,
    u64,
)> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = hint_extension {
        hint.with_extension(ext);
    }

    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| AudioError::UnsupportedFormat(err.to_string()))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or(AudioError::NoAudioTrack)?;

    let track_id = track.id;
    let audio_params = track
        .codec_params
        .as_ref()
        .and_then(|cp| cp.audio())
        .ok_or_else(|| AudioError::Decode("audio codec parameters missing".to_string()))?;

    let estimated_rate = audio_params.sample_rate;
    let estimated_frames = track.num_frames.unwrap_or(0);

    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .map_err(|err| AudioError::UnsupportedFormat(err.to_string()))?;

    Ok((format, track_id, decoder, estimated_rate, estimated_frames))
}

/// Converts interleaved `channels`-channel PCM into stereo `[L, R, ...]` appended to `out`.
pub(crate) fn push_downmixed_stereo(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        0 => {}
        1 => {
            out.reserve(interleaved.len() * 2);
            for &s in interleaved {
                out.push(s);
                out.push(s);
            }
        }
        2 => {
            out.extend_from_slice(interleaved);
        }
        n => {
            let frames = interleaved.len() / n;
            out.reserve(frames * 2);
            for frame in interleaved.chunks_exact(n) {
                if n >= 6 {
                    // Fold center (ch2) into L/R at -3 dB when surround channels are present.
                    let c = frame[2] * std::f32::consts::FRAC_1_SQRT_2;
                    out.push(frame[0] + c);
                    out.push(frame[1] + c);
                } else {
                    out.push(frame[0]);
                    out.push(frame[1]);
                }
            }
        }
    }
}

/// Resamples stereo interleaved `f32` audio from `src_rate` to `dst_rate` using `rubato`.
pub fn resample_stereo_f32(
    samples_stereo: &[f32],
    src_rate: u32,
    dst_rate: u32,
) -> AudioResult<Vec<f32>> {
    if src_rate == 0 || dst_rate == 0 {
        return Err(AudioError::InvalidParameter(
            "sample rates must be > 0".to_string(),
        ));
    }
    if samples_stereo.is_empty() || src_rate == dst_rate {
        return Ok(samples_stereo.to_vec());
    }
    if !samples_stereo.len().is_multiple_of(2) {
        return Err(AudioError::InvalidParameter(
            "stereo sample slice must have even length".to_string(),
        ));
    }

    let input_frames = samples_stereo.len() / 2;
    let ratio = dst_rate as f64 / src_rate as f64;
    let params = SincInterpolationParameters::new(128, WindowFunction::BlackmanHarris2)
        .oversampling_factor(128)
        .interpolation(SincInterpolationType::Cubic);

    let chunk_size = input_frames.clamp(1, 1024);
    let mut resampler =
        Async::<f32>::new_sinc(ratio, 1.1, &params, chunk_size, 2, FixedAsync::Input)
            .map_err(|err| AudioError::Resample(err.to_string()))?;

    let input_adapter = InterleavedSlice::new(samples_stereo, 2, input_frames)
        .map_err(|err| AudioError::Resample(err.to_string()))?;

    let output = resampler
        .process_all(&input_adapter, input_frames, None)
        .map_err(|err| AudioError::Resample(err.to_string()))?;

    Ok(output.take_data())
}

/// Stateful streaming stereo `f32` resampler that keeps RAM bounded while resampling long clips.
pub(crate) struct StreamingStereoResampler {
    src_rate: u32,
    dst_rate: u32,
    resampler: Option<Async<f32>>,
    pending_in: Vec<f32>,
    out_scratch: Vec<f32>,
    delay_remaining: usize,
    total_in_frames: u64,
    total_out_frames: u64,
}

impl StreamingStereoResampler {
    pub(crate) fn new(src_rate: u32, dst_rate: u32) -> AudioResult<Self> {
        if src_rate == 0 || dst_rate == 0 {
            return Err(AudioError::InvalidParameter(
                "sample rates must be > 0".to_string(),
            ));
        }
        let resampler = if src_rate == dst_rate {
            None
        } else {
            let ratio = dst_rate as f64 / src_rate as f64;
            let params = SincInterpolationParameters::new(128, WindowFunction::BlackmanHarris2)
                .oversampling_factor(128)
                .interpolation(SincInterpolationType::Cubic);
            let r = Async::<f32>::new_sinc(ratio, 1.1, &params, 1024, 2, FixedAsync::Input)
                .map_err(|err| AudioError::Resample(err.to_string()))?;
            Some(r)
        };
        let delay_remaining = resampler.as_ref().map_or(0, |r| r.output_delay());
        let out_cap = resampler
            .as_ref()
            .map_or(0, |r| r.output_frames_max() * 2);

        Ok(Self {
            src_rate,
            dst_rate,
            resampler,
            pending_in: Vec::new(),
            out_scratch: vec![0.0_f32; out_cap],
            delay_remaining,
            total_in_frames: 0,
            total_out_frames: 0,
        })
    }

    pub(crate) fn push_stereo<F>(&mut self, samples_stereo: &[f32], mut on_chunk: F) -> AudioResult<()>
    where
        F: FnMut(&[f32]) -> AudioResult<()>,
    {
        if samples_stereo.is_empty() {
            return Ok(());
        }
        self.total_in_frames += (samples_stereo.len() / 2) as u64;

        let Some(resampler) = self.resampler.as_mut() else {
            self.total_out_frames += (samples_stereo.len() / 2) as u64;
            return on_chunk(samples_stereo);
        };

        self.pending_in.extend_from_slice(samples_stereo);
        loop {
            let needed = resampler.input_frames_next();
            let avail_frames = self.pending_in.len() / 2;
            if avail_frames < needed {
                break;
            }
            let out_max = resampler.output_frames_next();
            if self.out_scratch.len() < out_max * 2 {
                self.out_scratch.resize(out_max * 2, 0.0);
            }
            let in_adapter = InterleavedSlice::new(&self.pending_in[..needed * 2], 2, needed)
                .map_err(|err| AudioError::Resample(err.to_string()))?;
            let mut out_adapter =
                InterleavedSlice::new_mut(&mut self.out_scratch, 2, out_max)
                    .map_err(|err| AudioError::Resample(err.to_string()))?;

            let (nbr_in, nbr_out) = resampler
                .process_into_buffer(&in_adapter, &mut out_adapter, None)
                .map_err(|err| AudioError::Resample(err.to_string()))?;

            self.pending_in.drain(..nbr_in * 2);
            Self::emit_trimmed(
                &self.out_scratch[..nbr_out * 2],
                &mut self.delay_remaining,
                &mut self.total_out_frames,
                &mut on_chunk,
            )?;
        }
        Ok(())
    }

    pub(crate) fn finish<F>(mut self, mut on_chunk: F) -> AudioResult<()>
    where
        F: FnMut(&[f32]) -> AudioResult<()>,
    {
        let Some(mut resampler) = self.resampler.take() else {
            return Ok(());
        };

        let expected_total_out =
            ((self.total_in_frames as f64) * (self.dst_rate as f64 / self.src_rate as f64)).ceil()
                as u64;

        let rem_frames = self.pending_in.len() / 2;
        if rem_frames > 0 {
            let needed = resampler.input_frames_next();
            let out_max = resampler.output_frames_next();
            if self.out_scratch.len() < out_max * 2 {
                self.out_scratch.resize(out_max * 2, 0.0);
            }
            let mut padded = std::mem::take(&mut self.pending_in);
            if padded.len() < needed * 2 {
                padded.resize(needed * 2, 0.0);
            }
            let in_adapter = InterleavedSlice::new(&padded, 2, needed)
                .map_err(|err| AudioError::Resample(err.to_string()))?;
            let mut out_adapter =
                InterleavedSlice::new_mut(&mut self.out_scratch, 2, out_max)
                    .map_err(|err| AudioError::Resample(err.to_string()))?;
            let indexing = rubato::Indexing::new().partial_len(rem_frames);
            let (_nbr_in, nbr_out) = resampler
                .process_into_buffer(&in_adapter, &mut out_adapter, Some(&indexing))
                .map_err(|err| AudioError::Resample(err.to_string()))?;

            Self::emit_capped(
                &self.out_scratch[..nbr_out * 2],
                &mut self.delay_remaining,
                &mut self.total_out_frames,
                expected_total_out,
                &mut on_chunk,
            )?;
        }

        while self.total_out_frames < expected_total_out {
            let needed = resampler.input_frames_next();
            let out_max = resampler.output_frames_next();
            if self.out_scratch.len() < out_max * 2 {
                self.out_scratch.resize(out_max * 2, 0.0);
            }
            let zeros = vec![0.0_f32; needed * 2];
            let in_adapter = InterleavedSlice::new(&zeros, 2, needed)
                .map_err(|err| AudioError::Resample(err.to_string()))?;
            let mut out_adapter =
                InterleavedSlice::new_mut(&mut self.out_scratch, 2, out_max)
                    .map_err(|err| AudioError::Resample(err.to_string()))?;
            let indexing = rubato::Indexing::new().partial_len(0);
            let (_nbr_in, nbr_out) = resampler
                .process_into_buffer(&in_adapter, &mut out_adapter, Some(&indexing))
                .map_err(|err| AudioError::Resample(err.to_string()))?;
            if nbr_out == 0 {
                break;
            }
            Self::emit_capped(
                &self.out_scratch[..nbr_out * 2],
                &mut self.delay_remaining,
                &mut self.total_out_frames,
                expected_total_out,
                &mut on_chunk,
            )?;
        }

        Ok(())
    }

    fn emit_trimmed<F>(
        samples: &[f32],
        delay_remaining: &mut usize,
        total_out_frames: &mut u64,
        on_chunk: &mut F,
    ) -> AudioResult<()>
    where
        F: FnMut(&[f32]) -> AudioResult<()>,
    {
        let frames = samples.len() / 2;
        if frames <= *delay_remaining {
            *delay_remaining -= frames;
            return Ok(());
        }
        let skip = *delay_remaining;
        *delay_remaining = 0;
        let slice = &samples[skip * 2..];
        *total_out_frames += (slice.len() / 2) as u64;
        on_chunk(slice)
    }

    fn emit_capped<F>(
        samples: &[f32],
        delay_remaining: &mut usize,
        total_out_frames: &mut u64,
        expected_total_out: u64,
        on_chunk: &mut F,
    ) -> AudioResult<()>
    where
        F: FnMut(&[f32]) -> AudioResult<()>,
    {
        let frames = samples.len() / 2;
        if frames <= *delay_remaining {
            *delay_remaining -= frames;
            return Ok(());
        }
        let skip = *delay_remaining;
        *delay_remaining = 0;
        let avail = &samples[skip * 2..];
        let remaining_needed = expected_total_out.saturating_sub(*total_out_frames) as usize;
        let take_frames = (avail.len() / 2).min(remaining_needed);
        if take_frames > 0 {
            *total_out_frames += take_frames as u64;
            on_chunk(&avail[..take_frames * 2])?;
        }
        Ok(())
    }
}

/// Encodes interleaved `f32` samples (`[-1.0, 1.0]`) into a standard 44-byte RIFF/PCM 16-bit WAV.
///
/// Useful for tests, fixtures, and examples without requiring an external WAV encoder crate.
pub fn encode_pcm16_wav_bytes(
    samples_interleaved_f32: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Vec<u8> {
    let ch = channels.max(1);
    let data_bytes_len = (samples_interleaved_f32.len() * 2) as u32;
    let riff_chunk_size = 36_u32.saturating_add(data_bytes_len);
    let byte_rate = sample_rate
        .saturating_mul(ch as u32)
        .saturating_mul(2);
    let block_align = ch.saturating_mul(2);

    let mut out = Vec::with_capacity(44 + data_bytes_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_chunk_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    out.extend_from_slice(&ch.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes()); // BitsPerSample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes_len.to_le_bytes());

    for &s in samples_interleaved_f32 {
        let clamped = s.clamp(-1.0, 1.0);
        let pcm = (clamped * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}
