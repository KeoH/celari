use crate::storage::AudioSource;

/// Default multi-resolution bucket sizes (in audio frames per bucket).
pub const DEFAULT_PEAK_RESOLUTIONS: [usize; 4] = [64, 256, 1024, 4096];

/// Minimum and maximum sample amplitude within one waveform bucket.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PeakBucket {
    pub min: f32,
    pub max: f32,
}

impl PeakBucket {
    /// Combines two peak buckets into their enveloping min/max range.
    #[inline]
    pub fn merge(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
}

/// A single resolution level inside [`WaveformPeaks`].
#[derive(Debug, Clone, PartialEq)]
pub struct PeakLevel {
    pub samples_per_bin: usize,
    pub buckets: Vec<PeakBucket>,
}

/// Multi-level waveform min/max peak cache for fast timeline rendering at any zoom level.
#[derive(Debug, Clone, PartialEq)]
pub struct WaveformPeaks {
    pub sample_rate: u32,
    pub total_frames: u64,
    pub levels: Vec<PeakLevel>,
}

impl WaveformPeaks {
    /// Builds multi-level peaks from any [`AudioSource`] using [`DEFAULT_PEAK_RESOLUTIONS`].
    ///
    /// Streams in chunks so computing peaks for 30-minute streaming files uses minimal RAM.
    pub fn from_source(source: &dyn AudioSource) -> Self {
        Self::from_source_with_resolutions(source, &DEFAULT_PEAK_RESOLUTIONS)
    }

    /// Builds multi-level peaks from an [`AudioSource`] for custom `resolutions` (frames/bin).
    pub fn from_source_with_resolutions(source: &dyn AudioSource, resolutions: &[usize]) -> Self {
        let mut sorted_res: Vec<usize> = resolutions.iter().copied().filter(|&r| r > 0).collect();
        sorted_res.sort_unstable();
        sorted_res.dedup();

        let total_frames = source.total_frames();
        let ch = source.channels().max(1) as usize;
        let sample_rate = source.sample_rate();

        if total_frames == 0 || sorted_res.is_empty() {
            let levels = sorted_res
                .into_iter()
                .map(|samples_per_bin| PeakLevel {
                    samples_per_bin,
                    buckets: Vec::new(),
                })
                .collect();
            return Self {
                sample_rate,
                total_frames,
                levels,
            };
        }

        let base_res = sorted_res[0];
        let base_buckets = compute_base_buckets_from_source(source, ch, base_res);

        let mut levels = Vec::with_capacity(sorted_res.len());
        levels.push(PeakLevel {
            samples_per_bin: base_res,
            buckets: base_buckets,
        });

        for &res in &sorted_res[1..] {
            let buckets = if res.is_multiple_of(base_res) {
                downsample_buckets(&levels[0].buckets, res / base_res)
            } else {
                compute_base_buckets_from_source(source, ch, res)
            };
            levels.push(PeakLevel {
                samples_per_bin: res,
                buckets,
            });
        }

        Self {
            sample_rate,
            total_frames,
            levels,
        }
    }

    /// Builds multi-level peaks directly from an in-memory stereo interleaved `f32` buffer.
    pub fn from_stereo_f32(samples_stereo: &[f32], sample_rate: u32) -> Self {
        Self::from_stereo_f32_with_resolutions(samples_stereo, sample_rate, &DEFAULT_PEAK_RESOLUTIONS)
    }

    /// Builds multi-level peaks from an in-memory stereo interleaved `f32` buffer with custom resolutions.
    pub fn from_stereo_f32_with_resolutions(
        samples_stereo: &[f32],
        sample_rate: u32,
        resolutions: &[usize],
    ) -> Self {
        let mut sorted_res: Vec<usize> = resolutions.iter().copied().filter(|&r| r > 0).collect();
        sorted_res.sort_unstable();
        sorted_res.dedup();

        let total_frames = (samples_stereo.len() / 2) as u64;
        if total_frames == 0 || sorted_res.is_empty() {
            let levels = sorted_res
                .into_iter()
                .map(|samples_per_bin| PeakLevel {
                    samples_per_bin,
                    buckets: Vec::new(),
                })
                .collect();
            return Self {
                sample_rate,
                total_frames,
                levels,
            };
        }

        let base_res = sorted_res[0];
        let base_buckets = compute_base_buckets_from_slice(samples_stereo, 2, base_res);

        let mut levels = Vec::with_capacity(sorted_res.len());
        levels.push(PeakLevel {
            samples_per_bin: base_res,
            buckets: base_buckets,
        });

        for &res in &sorted_res[1..] {
            let buckets = if res.is_multiple_of(base_res) {
                downsample_buckets(&levels[0].buckets, res / base_res)
            } else {
                compute_base_buckets_from_slice(samples_stereo, 2, res)
            };
            levels.push(PeakLevel {
                samples_per_bin: res,
                buckets,
            });
        }

        Self {
            sample_rate,
            total_frames,
            levels,
        }
    }

    /// Selects the coarsest precomputed level whose `samples_per_bin <= samples_per_pixel`,
    /// or the finest available level if zoomed in further.
    pub fn level_for_samples_per_pixel(&self, samples_per_pixel: f64) -> Option<&PeakLevel> {
        if self.levels.is_empty() {
            return None;
        }
        let target = samples_per_pixel.max(1.0);
        let mut best = &self.levels[0];
        for level in &self.levels {
            if (level.samples_per_bin as f64) <= target {
                best = level;
            } else {
                break;
            }
        }
        Some(best)
    }

    /// Queries `[start_frame, end_frame)` into `num_bins` display buckets using the best mip level.
    pub fn query_range(
        &self,
        start_frame: u64,
        end_frame: u64,
        num_bins: usize,
    ) -> Vec<PeakBucket> {
        if num_bins == 0 || end_frame <= start_frame || self.total_frames == 0 {
            return Vec::new();
        }
        let span = (end_frame - start_frame) as f64;
        let spp = span / num_bins as f64;
        let Some(level) = self.level_for_samples_per_pixel(spp) else {
            return vec![PeakBucket::default(); num_bins];
        };
        if level.buckets.is_empty() {
            return vec![PeakBucket::default(); num_bins];
        }

        let spb = level.samples_per_bin as f64;
        let mut out = Vec::with_capacity(num_bins);
        for bin in 0..num_bins {
            let f0 = start_frame as f64 + (bin as f64 / num_bins as f64) * span;
            let f1 = start_frame as f64 + ((bin + 1) as f64 / num_bins as f64) * span;
            let b0 = ((f0 / spb).floor() as usize).min(level.buckets.len() - 1);
            let b1 = ((f1 / spb).ceil() as usize)
                .max(b0 + 1)
                .min(level.buckets.len());

            let mut acc = level.buckets[b0];
            for &b in &level.buckets[(b0 + 1)..b1] {
                acc = acc.merge(b);
            }
            out.push(acc);
        }
        out
    }
}

fn compute_base_buckets_from_source(
    source: &dyn AudioSource,
    channels: usize,
    samples_per_bin: usize,
) -> Vec<PeakBucket> {
    let total_frames = source.total_frames();
    let total_bins = total_frames.div_ceil(samples_per_bin as u64) as usize;
    let mut buckets = Vec::with_capacity(total_bins);

    // Read multiples of samples_per_bin in ~16k-frame chunks.
    let chunk_bins = (16_384 / samples_per_bin).max(1);
    let chunk_frames = chunk_bins * samples_per_bin;
    let mut scratch = vec![0.0_f32; chunk_frames * channels];

    let mut frame_pos = 0_u64;
    while frame_pos < total_frames {
        let frames_read = source.read_frames(frame_pos, &mut scratch);
        if frames_read == 0 {
            break;
        }
        let slice = &scratch[..frames_read * channels];
        buckets.extend(compute_base_buckets_from_slice(
            slice,
            channels,
            samples_per_bin,
        ));
        frame_pos += frames_read as u64;
    }

    buckets
}

fn compute_base_buckets_from_slice(
    samples: &[f32],
    channels: usize,
    samples_per_bin: usize,
) -> Vec<PeakBucket> {
    let bin_samples = samples_per_bin * channels;
    samples
        .chunks(bin_samples)
        .map(|chunk| {
            let mut min_v = f32::INFINITY;
            let mut max_v = f32::NEG_INFINITY;
            for &s in chunk {
                min_v = min_v.min(s);
                max_v = max_v.max(s);
            }
            if min_v.is_finite() && max_v.is_finite() {
                PeakBucket {
                    min: min_v,
                    max: max_v,
                }
            } else {
                PeakBucket::default()
            }
        })
        .collect()
}

fn downsample_buckets(base: &[PeakBucket], factor: usize) -> Vec<PeakBucket> {
    if factor <= 1 {
        return base.to_vec();
    }
    base.chunks(factor)
        .map(|group| {
            let mut acc = group[0];
            for &b in &group[1..] {
                acc = acc.merge(b);
            }
            acc
        })
        .collect()
}
