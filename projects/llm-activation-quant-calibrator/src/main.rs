use clap::{Parser, Subcommand, ValueEnum};
use llm_activation_quant_calibrator::calibration::{
    calibrate, calibrate_histogram, CalibrationMethod, CalibrationOptions, CalibrationReport,
};
use llm_activation_quant_calibrator::input::{
    decode_binary, decode_histogram_binary, encode_binary, parse_histogram_jsonl, parse_jsonl,
    write_jsonl, ActivationData, HistogramData, Signedness, SCHEMA_VERSION,
};
use serde::Serialize;
use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::PathBuf;

const MAX_INPUT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(
    name = "aqcal",
    version,
    about = "Offline activation quantization calibration"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Calibrate one candidate quantization scheme and print a JSON report.
    Calibrate {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        bits: u8,
        #[arg(long, value_enum, default_value_t = MethodArg::Minmax)]
        scheme: MethodArg,
        /// Override the input channel axis.
        #[arg(long)]
        axis: Option<usize>,
        /// Calibrate the whole tensor as one range.
        #[arg(long, conflicts_with_all = ["axis", "group_size"])]
        tensor_wide: bool,
        /// Number of channels or flattened values per quantization group.
        #[arg(long)]
        group_size: Option<usize>,
        #[arg(long, default_value_t = 99.9)]
        percentile: f64,
        #[arg(long, default_value_t = 100_000)]
        reservoir_size: usize,
    },
    /// Compare all supported schemes using the same input and grouping.
    Compare {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        bits: u8,
        #[arg(long)]
        axis: Option<usize>,
        #[arg(long, conflicts_with_all = ["axis", "group_size"])]
        tensor_wide: bool,
        #[arg(long)]
        group_size: Option<usize>,
        #[arg(long, default_value_t = 99.9)]
        percentile: f64,
        #[arg(long, default_value_t = 100_000)]
        reservoir_size: usize,
    },
    /// Write a small deterministic synthetic calibration input.
    Fixture {
        #[arg(long)]
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = FixtureFormat::Jsonl)]
        format: FixtureFormat,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum MethodArg {
    Minmax,
    Percentile,
    Symmetric,
    Asymmetric,
    Mse,
}

impl MethodArg {
    fn method(self) -> CalibrationMethod {
        match self {
            Self::Minmax => CalibrationMethod::MinMax,
            Self::Percentile => CalibrationMethod::Percentile,
            Self::Symmetric => CalibrationMethod::Symmetric,
            Self::Asymmetric => CalibrationMethod::Asymmetric,
            Self::Mse => CalibrationMethod::Mse,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum FixtureFormat {
    Jsonl,
    Binary,
}

enum LoadedInput {
    Samples(ActivationData),
    Histogram(HistogramData),
}

impl LoadedInput {
    fn metadata(&self) -> (Option<usize>, Signedness) {
        match self {
            Self::Samples(data) => (data.axis, data.signedness),
            Self::Histogram(data) => (data.axis, data.signedness),
        }
    }

    fn calibrate(&self, options: &CalibrationOptions) -> Result<CalibrationReport, Box<dyn Error>> {
        match self {
            Self::Samples(data) => Ok(calibrate(&data.values, &data.shape, options)?),
            Self::Histogram(data) => Ok(calibrate_histogram(data, options)?),
        }
    }
}

#[derive(Serialize)]
struct ComparisonReport {
    reports: Vec<CalibrationReport>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("aqcal: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    match cli.command {
        Command::Calibrate {
            input,
            bits,
            scheme,
            axis,
            tensor_wide,
            group_size,
            percentile,
            reservoir_size,
        } => {
            let input = load_input(&input)?;
            let options = options_for(
                &input,
                bits,
                scheme.method(),
                axis,
                tensor_wide,
                group_size,
                percentile,
                reservoir_size,
            );
            write_json_line(&input.calibrate(&options)?)
        }
        Command::Compare {
            input,
            bits,
            axis,
            tensor_wide,
            group_size,
            percentile,
            reservoir_size,
        } => {
            let input = load_input(&input)?;
            let methods = [
                CalibrationMethod::MinMax,
                CalibrationMethod::Percentile,
                CalibrationMethod::Symmetric,
                CalibrationMethod::Asymmetric,
                CalibrationMethod::Mse,
            ];
            let reports = methods
                .into_iter()
                .map(|method| {
                    let options = options_for(
                        &input,
                        bits,
                        method,
                        axis,
                        tensor_wide,
                        group_size,
                        percentile,
                        reservoir_size,
                    );
                    input.calibrate(&options)
                })
                .collect::<Result<Vec<_>, _>>()?;
            write_json_line(&ComparisonReport { reports })
        }
        Command::Fixture { output, format } => write_fixture(&output, format),
    }
}

#[allow(clippy::too_many_arguments)]
fn options_for(
    input: &LoadedInput,
    bits: u8,
    method: CalibrationMethod,
    axis_override: Option<usize>,
    tensor_wide: bool,
    group_size: Option<usize>,
    percentile: f64,
    reservoir_size: usize,
) -> CalibrationOptions {
    let (input_axis, signedness) = input.metadata();
    CalibrationOptions {
        bits,
        signed: signedness == Signedness::Signed,
        method,
        axis: if tensor_wide {
            None
        } else {
            axis_override.or(input_axis)
        },
        group_size,
        percentile,
        reservoir_size,
        seed: 0,
    }
}

fn load_input(path: &PathBuf) -> Result<LoadedInput, Box<dyn Error>> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} byte limit").into());
    }
    if bytes.starts_with(b"AQCB") {
        if bytes.get(6) == Some(&1) {
            Ok(LoadedInput::Histogram(decode_histogram_binary(&bytes)?))
        } else {
            Ok(LoadedInput::Samples(decode_binary(&bytes)?))
        }
    } else {
        let first_record = bytes
            .split(|byte| *byte == b'\n')
            .find(|line| !line.iter().all(u8::is_ascii_whitespace))
            .ok_or("JSONL input contains no records")?;
        let record: serde_json::Value = serde_json::from_slice(first_record)?;
        if record.get("kind").and_then(serde_json::Value::as_str) == Some("histogram") {
            Ok(LoadedInput::Histogram(parse_histogram_jsonl(
                bytes.as_slice(),
            )?))
        } else {
            Ok(LoadedInput::Samples(parse_jsonl(bytes.as_slice())?))
        }
    }
}

fn write_json_line<T: Serialize>(value: &T) -> Result<(), Box<dyn Error>> {
    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer(&mut output, value)?;
    output.write_all(b"\n")?;
    Ok(())
}

fn write_fixture(path: &PathBuf, format: FixtureFormat) -> Result<(), Box<dyn Error>> {
    let data = ActivationData {
        version: SCHEMA_VERSION,
        shape: vec![3, 4],
        axis: Some(1),
        signedness: Signedness::Signed,
        sample_budget: 12,
        values: vec![
            0.05, 1.0, -0.5, 5.0, -0.1, 2.0, 0.5, -4.0, 0.15, -1.0, 0.25, 3.0,
        ],
    };
    let mut output = File::create(path)?;
    match format {
        FixtureFormat::Jsonl => write_jsonl(&mut output, &data)?,
        FixtureFormat::Binary => output.write_all(&encode_binary(&data)?)?,
    }
    Ok(())
}
