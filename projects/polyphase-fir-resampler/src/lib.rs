//! Stateful rational-rate audio resampling with a centered, windowed-sinc FIR.
//!
//! Output sample `n` is aligned to input time `n * down / up`. The symmetric
//! filter needs `half_width` future input frames before that output is ready,
//! which is the reported streaming lookahead latency. Missing samples before
//! the beginning and after the end of a stream are treated as zero. `flush`
//! emits every output whose aligned input time is before the end of the input.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;

pub mod synthetic;
pub mod verification;

const MAX_COEFFICIENTS: u128 = 8_000_000;

/// A reduced output-to-input rate ratio.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RateRatio {
    /// Number of output-rate ticks per input-rate tick.
    up: u32,
    /// Number of input-rate ticks per output-rate tick.
    down: u32,
}

impl RateRatio {
    /// Constructs and reduces a ratio from integer sample rates.
    pub fn from_rates(input_rate: u32, output_rate: u32) -> Result<Self, ResamplerError> {
        if input_rate == 0 || output_rate == 0 {
            return Err(ResamplerError::InvalidRate);
        }

        let divisor = gcd(input_rate, output_rate);
        Ok(Self {
            up: output_rate / divisor,
            down: input_rate / divisor,
        })
    }

    /// Numerator of the reduced output-to-input ratio.
    pub fn up(self) -> u32 {
        self.up
    }

    /// Denominator of the reduced output-to-input ratio.
    pub fn down(self) -> u32 {
        self.down
    }
}

/// FIR design constraints. Cutoff is expressed relative to the smaller
/// Nyquist frequency so both upsampling and downsampling retain a transition
/// band before the alias/image boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    /// Half the odd FIR tap count, so the total tap count is `2*half_width+1`.
    pub half_width: usize,
    /// Kaiser window beta parameter.
    pub beta: f64,
    /// Cutoff as a fraction of the smaller input/output Nyquist frequency.
    pub cutoff_fraction: f64,
}

impl Quality {
    /// High-rejection preset with a 193-tap kernel and a 10% Nyquist guard.
    pub const HIGH_QUALITY: Self = Self {
        half_width: 96,
        beta: 8.6,
        cutoff_fraction: 0.90,
    };

    /// Lower-cost preset with a 97-tap kernel and a 12% Nyquist guard.
    pub const BALANCED: Self = Self {
        half_width: 48,
        beta: 7.5,
        cutoff_fraction: 0.88,
    };
}

/// Validated rates, filter design and precomputed phase coefficient bank.
#[derive(Clone, Debug)]
pub struct ResamplerConfig {
    input_rate: u32,
    output_rate: u32,
    ratio: RateRatio,
    quality: Quality,
    effective_cutoff_fraction: f64,
    coefficients: Vec<Vec<f64>>,
}

impl ResamplerConfig {
    /// Builds a rational-rate filter bank from input and output rates.
    pub fn new(
        input_rate: u32,
        output_rate: u32,
        quality: Quality,
    ) -> Result<Self, ResamplerError> {
        let ratio = RateRatio::from_rates(input_rate, output_rate)?;
        if quality.half_width < 2
            || quality.half_width > 2048
            || !quality.beta.is_finite()
            || !(0.0..=16.0).contains(&quality.beta)
            || !quality.cutoff_fraction.is_finite()
            || !(0.5..=1.0).contains(&quality.cutoff_fraction)
        {
            return Err(ResamplerError::InvalidQuality);
        }

        let tap_count = quality
            .half_width
            .checked_mul(2)
            .and_then(|value| value.checked_add(1))
            .ok_or(ResamplerError::InvalidQuality)?;
        let coefficient_count = u128::from(ratio.up) * tap_count as u128;
        if coefficient_count > MAX_COEFFICIENTS {
            return Err(ResamplerError::CoefficientBankTooLarge {
                phases: ratio.up,
                taps_per_phase: tap_count,
            });
        }

        let relative_rate = f64::from(ratio.up) / f64::from(ratio.down);
        let effective_cutoff_fraction = quality.cutoff_fraction * relative_rate.min(1.0);
        let coefficients = (0..ratio.up)
            .map(|phase| phase_coefficients(phase, ratio.up, quality, effective_cutoff_fraction))
            .collect();

        Ok(Self {
            input_rate,
            output_rate,
            ratio,
            quality,
            effective_cutoff_fraction,
            coefficients,
        })
    }

    /// Input sample rate in frames per second.
    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    /// Output sample rate in frames per second.
    pub fn output_rate(&self) -> u32 {
        self.output_rate
    }

    /// Reduced output-to-input rate ratio.
    pub fn ratio(&self) -> RateRatio {
        self.ratio
    }

    /// Filter constraints used to build this bank.
    pub fn quality(&self) -> Quality {
        self.quality
    }

    /// Effective cutoff as a fraction of the input Nyquist frequency.
    pub fn cutoff_fraction(&self) -> f64 {
        self.effective_cutoff_fraction
    }

    /// Number of integer fractional-delay phases in the polyphase bank.
    pub fn phase_count(&self) -> u32 {
        self.ratio.up
    }

    /// Coefficients for one phase, ordered from offset `-half_width` to
    /// `+half_width` around the integer input-frame position.
    pub fn coefficients_for_phase(&self, phase: u32) -> Option<&[f64]> {
        self.coefficients.get(phase as usize).map(Vec::as_slice)
    }

    /// Maximum number of future input frames required before an output is
    /// available.
    pub fn latency_input_frames(&self) -> usize {
        self.quality.half_width
    }

    /// Delay expressed in seconds at the input sample rate.
    pub fn latency_seconds(&self) -> f64 {
        self.quality.half_width as f64 / f64::from(self.input_rate)
    }
}

/// A per-stream stateful polyphase FIR processor.
#[derive(Debug)]
pub struct StreamingResampler {
    config: ResamplerConfig,
    channels: usize,
    samples: VecDeque<f32>,
    buffer_start_frame: u64,
    input_frames: u64,
    next_base_frame: u64,
    phase: u32,
    finished: bool,
}

impl StreamingResampler {
    /// Creates an empty stream with a fixed channel count.
    pub fn new(config: ResamplerConfig, channels: usize) -> Result<Self, ResamplerError> {
        if channels == 0 {
            return Err(ResamplerError::InvalidChannels);
        }

        Ok(Self {
            config,
            channels,
            samples: VecDeque::new(),
            buffer_start_frame: 0,
            input_frames: 0,
            next_base_frame: 0,
            phase: 0,
            finished: false,
        })
    }

    /// Adds interleaved frames and returns all outputs for which the FIR's
    /// future context is available. Input length must be channel-aligned.
    pub fn process_interleaved(&mut self, input: &[f32]) -> Result<Vec<f32>, ResamplerError> {
        if self.finished {
            return Err(ResamplerError::AlreadyFlushed);
        }
        if !input.len().is_multiple_of(self.channels) {
            return Err(ResamplerError::MisalignedInput {
                samples: input.len(),
                channels: self.channels,
            });
        }

        let incoming_frames = input.len() / self.channels;
        let incoming_frames =
            u64::try_from(incoming_frames).map_err(|_| ResamplerError::CounterOverflow)?;
        self.input_frames = self
            .input_frames
            .checked_add(incoming_frames)
            .ok_or(ResamplerError::CounterOverflow)?;
        self.samples.extend(input.iter().copied());

        let output = self.produce(false)?;
        self.trim_history();
        Ok(output)
    }

    /// Ends the stream, zero-pads the right edge, and emits all remaining
    /// aligned output frames. Calling it again returns an empty vector.
    pub fn flush(&mut self) -> Result<Vec<f32>, ResamplerError> {
        if self.finished {
            return Ok(Vec::new());
        }
        let output = self.produce(true)?;
        self.samples.clear();
        self.buffer_start_frame = self.input_frames;
        self.finished = true;
        Ok(output)
    }

    /// Discards all buffered samples and starts a fresh stream.
    pub fn reset(&mut self) {
        self.samples.clear();
        self.buffer_start_frame = 0;
        self.input_frames = 0;
        self.next_base_frame = 0;
        self.phase = 0;
        self.finished = false;
    }

    /// Number of input channels configured for this stream.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Number of complete input frames accepted since the last reset.
    pub fn input_frames(&self) -> u64 {
        self.input_frames
    }

    /// Number of queued input payload bytes retained for future outputs.
    pub fn buffered_bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>()
    }

    /// Streaming lookahead in input frames.
    pub fn latency_input_frames(&self) -> usize {
        self.config.latency_input_frames()
    }

    /// Streaming lookahead in seconds.
    pub fn latency_seconds(&self) -> f64 {
        self.config.latency_seconds()
    }

    fn produce(&mut self, finalizing: bool) -> Result<Vec<f32>, ResamplerError> {
        let half_width = self.config.quality.half_width;
        let mut output = Vec::new();

        while self.next_base_frame < self.input_frames {
            if !finalizing
                && self.next_base_frame.saturating_add(half_width as u64) >= self.input_frames
            {
                break;
            }

            let coefficients = &self.config.coefficients[self.phase as usize];
            for channel in 0..self.channels {
                let mut sum = 0.0;
                for (tap, coefficient) in coefficients.iter().enumerate() {
                    let offset = tap as i64 - half_width as i64;
                    let input_frame = i128::from(self.next_base_frame) + i128::from(offset);
                    if input_frame < 0 || input_frame >= i128::from(self.input_frames) {
                        continue;
                    }

                    let input_frame = input_frame as u64;
                    if input_frame < self.buffer_start_frame {
                        return Err(ResamplerError::HistoryInvariantViolation);
                    }
                    let frame_offset = (input_frame - self.buffer_start_frame) as usize;
                    let sample_offset = frame_offset * self.channels + channel;
                    let sample = self
                        .samples
                        .get(sample_offset)
                        .ok_or(ResamplerError::HistoryInvariantViolation)?;
                    sum += f64::from(*sample) * coefficient;
                }
                output.push(sum as f32);
            }

            self.advance_phase()?;
        }

        Ok(output)
    }

    fn advance_phase(&mut self) -> Result<(), ResamplerError> {
        let accumulated = u64::from(self.phase) + u64::from(self.config.ratio.down);
        let advance = accumulated / u64::from(self.config.ratio.up);
        self.next_base_frame = self
            .next_base_frame
            .checked_add(advance)
            .ok_or(ResamplerError::CounterOverflow)?;
        self.phase = (accumulated % u64::from(self.config.ratio.up)) as u32;
        Ok(())
    }

    fn trim_history(&mut self) {
        let history_start = self
            .next_base_frame
            .saturating_sub(self.config.quality.half_width as u64)
            .min(self.input_frames);
        while self.buffer_start_frame < history_start {
            for _ in 0..self.channels {
                self.samples.pop_front();
            }
            self.buffer_start_frame += 1;
        }
    }
}

/// Scalar direct-convolution reference using the same FIR design and boundary
/// convention as the streaming processor.
pub fn reference_resample(
    input: &[f32],
    channels: usize,
    config: &ResamplerConfig,
) -> Result<Vec<f32>, ResamplerError> {
    if channels == 0 {
        return Err(ResamplerError::InvalidChannels);
    }
    if !input.len().is_multiple_of(channels) {
        return Err(ResamplerError::MisalignedInput {
            samples: input.len(),
            channels,
        });
    }

    let input_frames = input.len() / channels;
    let output_frames = expected_output_frames(input_frames, config.ratio)?;
    let output_len = usize::try_from(output_frames)
        .ok()
        .and_then(|frames| frames.checked_mul(channels))
        .ok_or(ResamplerError::OutputTooLarge)?;
    let mut output = Vec::with_capacity(output_len);
    let half_width = config.quality.half_width;
    let mut base_frame = 0_u64;
    let mut phase = 0_u32;

    for _ in 0..output_frames {
        let coefficients = &config.coefficients[phase as usize];
        for channel in 0..channels {
            let mut sum = 0.0;
            for (tap, coefficient) in coefficients.iter().enumerate() {
                let offset = tap as i64 - half_width as i64;
                let input_frame = i128::from(base_frame) + i128::from(offset);
                if input_frame < 0 || input_frame >= input_frames as i128 {
                    continue;
                }
                let sample_offset = input_frame as usize * channels + channel;
                sum += f64::from(input[sample_offset]) * coefficient;
            }
            output.push(sum as f32);
        }

        let accumulated = u64::from(phase) + u64::from(config.ratio.down);
        base_frame += accumulated / u64::from(config.ratio.up);
        phase = (accumulated % u64::from(config.ratio.up)) as u32;
    }

    Ok(output)
}

/// Exact number of output frames emitted after flushing an input of `N`
/// frames. The result is `ceil(N * up / down)`.
pub fn expected_output_frames(
    input_frames: usize,
    ratio: RateRatio,
) -> Result<u64, ResamplerError> {
    let numerator = input_frames as u128 * u128::from(ratio.up);
    let denominator = u128::from(ratio.down);
    let frames = numerator.div_ceil(denominator);
    u64::try_from(frames).map_err(|_| ResamplerError::CounterOverflow)
}

fn phase_coefficients(phase: u32, phases: u32, quality: Quality, cutoff: f64) -> Vec<f64> {
    let fraction = f64::from(phase) / f64::from(phases);
    let half_width = quality.half_width;
    let denominator = bessel_i0(quality.beta);
    let mut coefficients = Vec::with_capacity(half_width * 2 + 1);
    let mut sum = 0.0;

    for offset in -(half_width as isize)..=(half_width as isize) {
        let distance = offset as f64 - fraction;
        let window_position = distance / half_width as f64;
        let window = if window_position.abs() <= 1.0 {
            bessel_i0(quality.beta * (1.0 - window_position * window_position).sqrt()) / denominator
        } else {
            0.0
        };
        let coefficient = cutoff * sinc(cutoff * distance) * window;
        coefficients.push(coefficient);
        sum += coefficient;
    }

    for coefficient in &mut coefficients {
        *coefficient /= sum;
    }
    coefficients
}

fn sinc(value: f64) -> f64 {
    if value.abs() < 1.0e-12 {
        1.0
    } else {
        let argument = std::f64::consts::PI * value;
        argument.sin() / argument
    }
}

fn bessel_i0(value: f64) -> f64 {
    let quarter_square = value * value / 4.0;
    let mut term = 1.0;
    let mut sum = 1.0;
    for index in 1..=40 {
        term *= quarter_square / (index as f64 * index as f64);
        sum += term;
        if term <= sum * 1.0e-16 {
            break;
        }
    }
    sum
}

fn gcd(mut left: u32, mut right: u32) -> u32 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}

/// Errors produced by configuration, stream input, and output accounting.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResamplerError {
    InvalidRate,
    InvalidQuality,
    InvalidChannels,
    MisalignedInput { samples: usize, channels: usize },
    AlreadyFlushed,
    CoefficientBankTooLarge { phases: u32, taps_per_phase: usize },
    CounterOverflow,
    OutputTooLarge,
    HistoryInvariantViolation,
}

impl fmt::Display for ResamplerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRate => write!(formatter, "sample rates must be nonzero"),
            Self::InvalidQuality => write!(formatter, "FIR quality parameters are invalid"),
            Self::InvalidChannels => write!(formatter, "channel count must be nonzero"),
            Self::MisalignedInput { samples, channels } => write!(
                formatter,
                "interleaved sample count {samples} is not divisible by {channels} channels"
            ),
            Self::AlreadyFlushed => write!(formatter, "cannot process input after flush"),
            Self::CoefficientBankTooLarge {
                phases,
                taps_per_phase,
            } => write!(
                formatter,
                "coefficient bank of {phases} phases by {taps_per_phase} taps exceeds the supported size"
            ),
            Self::CounterOverflow => write!(formatter, "stream frame counter overflow"),
            Self::OutputTooLarge => write!(formatter, "requested output does not fit in memory"),
            Self::HistoryInvariantViolation => {
                write!(formatter, "required filter history was discarded")
            }
        }
    }
}

impl Error for ResamplerError {}

pub type Result<T, E = ResamplerError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_reduce_and_flush_accounting_is_exact() {
        assert_eq!(
            RateRatio::from_rates(44_100, 48_000).unwrap(),
            RateRatio { up: 160, down: 147 }
        );
        let ratio = RateRatio::from_rates(48_000, 16_000).unwrap();
        for frames in 0..40 {
            assert_eq!(
                expected_output_frames(frames, ratio).unwrap(),
                ((frames as u64 * u64::from(ratio.up)) + u64::from(ratio.down) - 1)
                    / u64::from(ratio.down)
            );
        }
    }

    #[test]
    fn streaming_matches_reference_across_chunks_and_channels() {
        let config = ResamplerConfig::new(44_100, 48_000, Quality::HIGH_QUALITY).unwrap();
        let input: Vec<f32> = (0..211 * 2)
            .map(|index| ((index * 31 % 127) as f32 / 63.0) - 1.0)
            .collect();
        let reference = reference_resample(&input, 2, &config).unwrap();
        let mut stream = StreamingResampler::new(config, 2).unwrap();
        let mut output = Vec::new();
        for chunk in input.chunks(18) {
            output.extend(stream.process_interleaved(chunk).unwrap());
        }
        output.extend(stream.flush().unwrap());
        assert_eq!(output.len(), reference.len());
        assert!(output
            .iter()
            .zip(reference)
            .all(|(actual, expected)| (actual - expected).abs() < 1.0e-6));
    }

    #[test]
    fn reset_clears_phase_and_flush_is_idempotent() {
        let config = ResamplerConfig::new(48_000, 16_000, Quality::BALANCED).unwrap();
        let mut stream = StreamingResampler::new(config, 1).unwrap();
        let first = stream.process_interleaved(&[1.0; 16]).unwrap();
        assert!(first.is_empty());
        assert!(!stream.flush().unwrap().is_empty());
        assert!(stream.flush().unwrap().is_empty());
        stream.reset();
        assert_eq!(stream.input_frames(), 0);
        assert!(!stream.process_interleaved(&[1.0; 200]).unwrap().is_empty());
    }
}
