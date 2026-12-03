use std::error::Error;
use std::path::Path;

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use polyphase_fir_resampler::{Quality, ResamplerConfig, StreamingResampler};

const INPUT_CHUNK_FRAMES: usize = 1_024;

pub fn convert_wav(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    output_rate: u32,
    quality: Quality,
) -> Result<(), Box<dyn Error>> {
    let input_path = input_path.as_ref();
    let output_path = output_path.as_ref();
    if input_path == output_path {
        return Err("input and output WAV paths must differ".into());
    }

    let reader = WavReader::open(input_path)?;
    let input_spec = reader.spec();
    validate_input_spec(input_spec)?;
    let config = ResamplerConfig::new(input_spec.sample_rate, output_rate, quality)?;
    let resampler = StreamingResampler::new(config, usize::from(input_spec.channels))?;

    let output_spec = WavSpec {
        channels: input_spec.channels,
        sample_rate: output_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let output_file = WavWriter::create(output_path, output_spec)?;
    write_streaming_conversion(reader, output_file, input_spec, resampler)
}

fn validate_input_spec(spec: WavSpec) -> Result<(), Box<dyn Error>> {
    if spec.channels == 0 {
        return Err("WAV input must have at least one channel".into());
    }
    if spec.sample_rate == 0 {
        return Err("WAV input sample rate must be nonzero".into());
    }
    match spec.sample_format {
        SampleFormat::Int if (8..=32).contains(&spec.bits_per_sample) => Ok(()),
        SampleFormat::Float if spec.bits_per_sample == 32 => Ok(()),
        SampleFormat::Int => Err(format!(
            "unsupported PCM integer width: {} bits",
            spec.bits_per_sample
        )
        .into()),
        SampleFormat::Float => Err(format!(
            "unsupported floating-point WAV width: {} bits",
            spec.bits_per_sample
        )
        .into()),
    }
}

fn write_streaming_conversion<R: std::io::Read, W: std::io::Write + std::io::Seek>(
    mut reader: WavReader<R>,
    mut writer: WavWriter<W>,
    input_spec: WavSpec,
    mut resampler: StreamingResampler,
) -> Result<(), Box<dyn Error>> {
    let channels = usize::from(input_spec.channels);
    let scale = 2.0_f32.powi(i32::from(input_spec.bits_per_sample) - 1);
    let mut samples: Box<dyn Iterator<Item = Result<f32, hound::Error>> + '_> =
        match input_spec.sample_format {
            SampleFormat::Int => Box::new(
                reader
                    .samples::<i32>()
                    .map(|sample| sample.map(|value| value as f32 / scale)),
            ),
            SampleFormat::Float => Box::new(reader.samples::<f32>()),
        };

    let chunk_capacity = INPUT_CHUNK_FRAMES * channels;
    let mut input_chunk = Vec::with_capacity(chunk_capacity);
    loop {
        input_chunk.clear();
        let mut reached_end = false;
        for _ in 0..chunk_capacity {
            match samples.next() {
                Some(Ok(sample)) => input_chunk.push(sample),
                Some(Err(error)) => return Err(error.into()),
                None => {
                    reached_end = true;
                    break;
                }
            }
        }

        if input_chunk.len() % channels != 0 {
            return Err("WAV sample count is not a whole number of frames".into());
        }
        if !input_chunk.is_empty() {
            write_output(&mut writer, &resampler.process_interleaved(&input_chunk)?)?;
        }
        if reached_end {
            break;
        }
    }

    write_output(&mut writer, &resampler.flush()?)?;
    writer.finalize()?;
    Ok(())
}

fn write_output<W: std::io::Write + std::io::Seek>(
    writer: &mut WavWriter<W>,
    samples: &[f32],
) -> Result<(), hound::Error> {
    for sample in samples {
        let normalized = sample.clamp(-1.0, 1.0);
        let scale = if normalized < 0.0 {
            f32::from(i16::MIN).abs()
        } else {
            f32::from(i16::MAX)
        };
        let quantized = (normalized * scale).round() as i16;
        writer.write_sample(quantized)?;
    }
    Ok(())
}
