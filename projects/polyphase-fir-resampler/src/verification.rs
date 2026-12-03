//! Signal generators, numerical verification, and measurement helpers.

use std::time::Instant;

use crate::{reference_resample, synthetic, Quality, ResamplerConfig, StreamingResampler};

const ERROR_TOLERANCE: f64 = 1.0e-5;
const TEST_CHANNELS: usize = 2;

#[derive(Debug, Clone)]
pub struct RateVerification {
    pub input_rate: u32,
    pub output_rate: u32,
    pub expected_samples: usize,
    pub actual_samples: usize,
    pub output_count_matches: bool,
    pub max_abs_error: f64,
    pub chunk_invariance_error: f64,
    pub passed: bool,
    pub passband_error_db: f64,
    pub stopband_attenuation_db: f64,
    pub passband_edge_hz: f64,
    pub stopband_edge_hz: f64,
}

#[derive(Debug, Clone)]
pub struct BenchmarkReport {
    pub input_rate: u32,
    pub output_rate: u32,
    pub samples_per_second: f64,
    pub buffering_bytes: usize,
    pub passband_error_db: f64,
    pub stopband_attenuation_db: f64,
    pub passband_edge_hz: f64,
    pub stopband_edge_hz: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct FrequencyResponse {
    /// Worst sampled absolute passband magnitude error, expressed in decibels.
    pub passband_error_db: f64,
    /// Lowest measured attenuation in the declared stopband, expressed in dB.
    pub stopband_attenuation_db: f64,
    /// Passband and stopband edges in Hz, referenced to the input rate.
    pub passband_edge_hz: f64,
    pub stopband_edge_hz: f64,
}

/// Verify output accounting and numerical agreement for each input/output rate pair.
///
/// The signal contains both a swept sinusoid and a frame-aligned impulse. Random
/// chunk lengths are selected in frames, so channel samples can never be split.
pub fn run_verification(
    seed: u64,
    rates: &[(u32, u32)],
    random_chunks: bool,
) -> std::result::Result<Vec<RateVerification>, Box<dyn std::error::Error>> {
    let mut reports = Vec::with_capacity(rates.len());

    for &(input_rate, output_rate) in rates {
        let config = ResamplerConfig::new(input_rate, output_rate, Quality::HIGH_QUALITY)?;
        let input_frames = 8_193;
        let mut input = synthetic::sine_sweep(
            input_frames,
            TEST_CHANNELS,
            30.0,
            f64::from(input_rate) * 0.47,
            input_rate,
        )?;
        let impulse_at = input_frames / 3;
        for channel in 0..TEST_CHANNELS {
            input[impulse_at * TEST_CHANNELS + channel] += 0.5 / (channel as f32 + 1.0);
        }

        let reference = reference_resample(&input, TEST_CHANNELS, &config)?;
        let mut contiguous = StreamingResampler::new(config.clone(), TEST_CHANNELS)?;
        let mut contiguous_output = contiguous.process_interleaved(&input)?;
        contiguous_output.extend(contiguous.flush()?);

        let mut chunked = StreamingResampler::new(config.clone(), TEST_CHANNELS)?;
        let mut chunked_output = Vec::with_capacity(reference.len());
        let mut rng = seed_for_pair(seed, input_rate, output_rate);
        let mut frame = 0usize;
        while frame < input_frames {
            let remaining = input_frames - frame;
            let chunk_frames = if random_chunks {
                1 + (next_random(&mut rng) as usize % remaining.min(1_024))
            } else {
                remaining.min(257)
            };
            let start = frame * TEST_CHANNELS;
            let end = (frame + chunk_frames) * TEST_CHANNELS;
            chunked_output.extend(chunked.process_interleaved(&input[start..end])?);
            frame += chunk_frames;
        }
        chunked_output.extend(chunked.flush()?);

        let expected_frames = expected_output_frames(input_frames, &config)?;
        let actual_frames = chunked_output.len() / TEST_CHANNELS;
        let output_count_matches = actual_frames == expected_frames
            && contiguous_output.len() == reference.len()
            && chunked_output.len() == reference.len();
        let max_abs_error = maximum_difference(&chunked_output, &reference);
        let chunk_invariance_error = maximum_difference(&chunked_output, &contiguous_output);
        let response = measure_frequency_response(&config);
        let passed = output_count_matches
            && max_abs_error <= ERROR_TOLERANCE
            && chunk_invariance_error <= ERROR_TOLERANCE
            && response.stopband_attenuation_db >= 50.0;

        reports.push(RateVerification {
            input_rate,
            output_rate,
            expected_samples: expected_frames,
            actual_samples: actual_frames,
            output_count_matches,
            max_abs_error,
            chunk_invariance_error,
            passed,
            passband_error_db: response.passband_error_db,
            stopband_attenuation_db: response.stopband_attenuation_db,
            passband_edge_hz: response.passband_edge_hz,
            stopband_edge_hz: response.stopband_edge_hz,
        });
    }

    Ok(reports)
}

/// Measure processing throughput and the largest retained input buffer observed.
pub fn benchmark_rates(
    rates: &[(u32, u32)],
) -> std::result::Result<Vec<BenchmarkReport>, Box<dyn std::error::Error>> {
    let mut reports = Vec::with_capacity(rates.len());

    for &(input_rate, output_rate) in rates {
        let config = ResamplerConfig::new(input_rate, output_rate, Quality::HIGH_QUALITY)?;
        let input_frames = (u64::from(input_rate) * 3).min(500_000) as usize;
        let input = synthetic::sine_sweep(
            input_frames,
            1,
            40.0,
            f64::from(input_rate) * 0.45,
            input_rate,
        )?;
        let mut resampler = StreamingResampler::new(config.clone(), 1)?;
        let mut max_buffering_bytes = resampler.buffered_bytes();
        let start = Instant::now();
        let mut output_frames = 0usize;

        for chunk in input.chunks(1_024) {
            output_frames += resampler.process_interleaved(chunk)?.len();
            max_buffering_bytes = max_buffering_bytes.max(resampler.buffered_bytes());
        }
        output_frames += resampler.flush()?.len();
        let elapsed = start.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
        let response = measure_frequency_response(&config);

        reports.push(BenchmarkReport {
            input_rate,
            output_rate,
            samples_per_second: output_frames as f64 / elapsed,
            buffering_bytes: max_buffering_bytes,
            passband_error_db: response.passband_error_db,
            stopband_attenuation_db: response.stopband_attenuation_db,
            passband_edge_hz: response.passband_edge_hz,
            stopband_edge_hz: response.stopband_edge_hz,
        });
    }

    Ok(reports)
}

/// Measure the worst passband deviation and stopband attenuation over a sampled grid.
///
/// The response is evaluated independently for representative phase banks. The passband
/// ends at 75% of the configured cutoff, leaving transition margin. For decimation, the
/// stopband starts 5% above output Nyquist. For interpolation, it starts halfway through
/// the configured transition band before input Nyquist.
pub fn measure_frequency_response(config: &ResamplerConfig) -> FrequencyResponse {
    let input_rate = f64::from(config.input_rate());
    let nyquist_hz = input_rate * 0.5;
    let cutoff = config.cutoff_fraction().clamp(f64::EPSILON, 1.0);
    let passband_fraction = cutoff * 0.75;
    let ratio = config.ratio();
    let output_nyquist_fraction = (f64::from(ratio.up()) / f64::from(ratio.down())).min(1.0);
    let stopband_fraction = if output_nyquist_fraction < 1.0 {
        (output_nyquist_fraction * 1.05).min(0.999_999)
    } else {
        (cutoff + (1.0 - cutoff) * 0.5).min(0.999_999)
    };
    let phase_count = config.phase_count().max(1);
    let sampled_phases = phase_count.min(16);
    let frequency_steps = 512usize;
    let mut max_passband_error = 0.0f64;
    let mut max_stopband_gain = 0.0f64;

    for phase_sample in 0..sampled_phases {
        let phase =
            ((u64::from(phase_sample) * u64::from(phase_count)) / u64::from(sampled_phases)) as u32;
        let Some(coefficients) = config.coefficients_for_phase(phase) else {
            continue;
        };
        if coefficients.is_empty() {
            continue;
        }

        for step in 0..=frequency_steps {
            let frequency_fraction = step as f64 / frequency_steps as f64;
            let magnitude = response_magnitude(coefficients, frequency_fraction);
            if frequency_fraction <= passband_fraction {
                if magnitude > 0.0 {
                    max_passband_error = max_passband_error.max((20.0 * magnitude.log10()).abs());
                } else {
                    max_passband_error = f64::INFINITY;
                }
            }
            if frequency_fraction >= stopband_fraction {
                max_stopband_gain = max_stopband_gain.max(magnitude);
            }
        }
    }

    let stopband_attenuation_db = if max_stopband_gain > 0.0 {
        -20.0 * max_stopband_gain.log10()
    } else {
        f64::INFINITY
    };

    FrequencyResponse {
        passband_error_db: max_passband_error,
        stopband_attenuation_db,
        passband_edge_hz: passband_fraction * nyquist_hz,
        stopband_edge_hz: stopband_fraction * nyquist_hz,
    }
}

fn response_magnitude(coefficients: &[f64], frequency_fraction_of_nyquist: f64) -> f64 {
    let omega = std::f64::consts::PI * frequency_fraction_of_nyquist;
    let mut real = 0.0;
    let mut imaginary = 0.0;
    for (index, coefficient) in coefficients.iter().enumerate() {
        let angle = omega * index as f64;
        real += coefficient * angle.cos();
        imaginary -= coefficient * angle.sin();
    }
    real.hypot(imaginary)
}

fn expected_output_frames(
    input_frames: usize,
    config: &ResamplerConfig,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let frames = crate::expected_output_frames(input_frames, config.ratio())?;
    Ok(usize::try_from(frames)?)
}

fn maximum_difference(left: &[f32], right: &[f32]) -> f64 {
    if left.len() != right.len() {
        return f64::INFINITY;
    }
    left.iter()
        .zip(right)
        .map(|(left, right)| f64::from((*left - *right).abs()))
        .fold(0.0, f64::max)
}

fn seed_for_pair(seed: u64, input_rate: u32, output_rate: u32) -> u64 {
    seed ^ (u64::from(input_rate) << 32) ^ u64::from(output_rate)
}

fn next_random(state: &mut u64) -> u64 {
    let mut value = *state;
    if value == 0 {
        value = 0x9e37_79b9_7f4a_7c15;
    }
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    *state = value;
    value
}
