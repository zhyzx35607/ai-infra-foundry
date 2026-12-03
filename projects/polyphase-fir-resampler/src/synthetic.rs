//! Small deterministic signals for exercising resampler behavior.

use std::error::Error;
use std::fmt;

/// Creates an interleaved, zero-valued signal with a unit impulse in every
/// channel at `at_frame`. An out-of-range impulse position leaves silence.
pub fn impulse(frames: usize, channels: usize, at_frame: usize) -> Vec<f32> {
    let mut output = vec![0.0; frames.saturating_mul(channels)];
    if channels > 0 && at_frame < frames {
        let first_sample = at_frame * channels;
        for channel in 0..channels {
            output[first_sample + channel] = 1.0;
        }
    }
    output
}

/// Generates a logarithmic sine sweep replicated across interleaved channels.
/// Both endpoint frequencies must be positive and below the input Nyquist
/// frequency.
pub fn sine_sweep(
    frames: usize,
    channels: usize,
    start_hz: f64,
    end_hz: f64,
    sample_rate: u32,
) -> Result<Vec<f32>, SyntheticError> {
    if channels == 0 || sample_rate == 0 {
        return Err(SyntheticError::InvalidDimensions);
    }
    let nyquist = f64::from(sample_rate) / 2.0;
    if !start_hz.is_finite()
        || !end_hz.is_finite()
        || start_hz <= 0.0
        || end_hz <= 0.0
        || start_hz >= nyquist
        || end_hz >= nyquist
    {
        return Err(SyntheticError::InvalidFrequency);
    }
    let sample_count = frames
        .checked_mul(channels)
        .ok_or(SyntheticError::OutputTooLarge)?;
    let mut output = Vec::with_capacity(sample_count);
    if frames == 0 {
        return Ok(output);
    }

    let duration = frames as f64 / f64::from(sample_rate);
    let log_ratio = (end_hz / start_hz).ln();
    for frame in 0..frames {
        let time = frame as f64 / f64::from(sample_rate);
        let phase = if log_ratio.abs() < 1.0e-12 {
            2.0 * std::f64::consts::PI * start_hz * time
        } else {
            let growth = log_ratio / duration;
            2.0 * std::f64::consts::PI * start_hz * (growth * time).exp_m1() / growth
        };
        let sample = phase.sin() as f32;
        output.extend(std::iter::repeat_n(sample, channels));
    }
    Ok(output)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SyntheticError {
    InvalidDimensions,
    InvalidFrequency,
    OutputTooLarge,
}

impl fmt::Display for SyntheticError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions => {
                write!(formatter, "sample rate and channel count must be nonzero")
            }
            Self::InvalidFrequency => write!(
                formatter,
                "sweep endpoints must be finite, positive, and below Nyquist"
            ),
            Self::OutputTooLarge => write!(formatter, "synthetic signal does not fit in memory"),
        }
    }
}

impl Error for SyntheticError {}
