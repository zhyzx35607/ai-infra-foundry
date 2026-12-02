use clap::{Parser, ValueEnum};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use telemetry_cardinality_analyzer::{analyze, AnalyzerOptions, CountMode};

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Exact,
    Hll,
}

#[derive(Parser)]
#[command(about = "Bounded-memory OpenTelemetry metric cardinality analyzer")]
struct Args {
    #[arg(default_value = "-")]
    input: String,
    #[arg(long, value_enum, default_value = "hll")]
    mode: Mode,
    #[arg(long, default_value_t = 12)]
    precision: u8,
    #[arg(long, default_value_t = 1_000_000)]
    max_exact_series: usize,
    #[arg(long, default_value_t = 256)]
    max_tracked_values: usize,
    #[arg(long, default_value_t = 1024 * 1024)]
    max_line_bytes: usize,
    #[arg(long, default_value_t = 10_000)]
    max_metrics: usize,
    #[arg(long, default_value_t = 256)]
    max_attributes_per_metric: usize,
    #[arg(long, default_value_t = 20)]
    top: usize,
    #[arg(long)]
    lowercase: bool,
    #[arg(long, default_value = "")]
    budget: Vec<String>,
    #[arg(long)]
    benchmark_samples: Option<u64>,
    #[arg(long, default_value_t = 10_000)]
    benchmark_cardinality: u64,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long)]
    output: Option<PathBuf>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("telemetry-cardinality-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let mut budgets = BTreeMap::new();
    for entry in &args.budget {
        let (metric, count) = entry
            .split_once('=')
            .ok_or("budget must use metric=count")?;
        budgets.insert(metric.to_owned(), count.parse()?);
    }
    let mode = match args.mode {
        Mode::Exact => CountMode::Exact,
        Mode::Hll => CountMode::HyperLogLog {
            precision: args.precision,
        },
    };
    let options = AnalyzerOptions {
        count_mode: mode,
        max_exact_series: args.max_exact_series,
        max_tracked_values: args.max_tracked_values,
        max_line_bytes: args.max_line_bytes,
        max_metrics: args.max_metrics,
        max_attributes_per_metric: args.max_attributes_per_metric,
        top_n: args.top,
        lowercase_values: args.lowercase,
        budgets,
        ..AnalyzerOptions::default()
    };
    let report = if let Some(count) = args.benchmark_samples {
        analyze(
            BufReader::new(Synthetic::new(count, args.benchmark_cardinality, args.seed)),
            &options,
        )?
    } else {
        let reader: Box<dyn BufRead> = if args.input == "-" {
            Box::new(BufReader::new(io::stdin()))
        } else {
            Box::new(BufReader::new(File::open(&args.input)?))
        };
        analyze(reader, &options)?
    };
    let json = serde_json::to_string_pretty(&report)?;
    match args.output {
        Some(path) => {
            let mut file = File::create(path)?;
            writeln!(file, "{json}")?;
        }
        None => println!("{json}"),
    }
    Ok(())
}

struct Synthetic {
    remaining: u64,
    cardinality: u64,
    state: u64,
    pending: Vec<u8>,
}

impl Synthetic {
    fn new(samples: u64, cardinality: u64, seed: u64) -> Self {
        Self {
            remaining: samples,
            cardinality: cardinality.max(1),
            state: seed,
            pending: Vec::new(),
        }
    }
}

impl Read for Synthetic {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let mut written = 0;
        while written < output.len() {
            if self.pending.is_empty() {
                if self.remaining == 0 {
                    break;
                }
                self.state = self
                    .state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let mut mixed = self.state;
                mixed ^= mixed >> 30;
                mixed = mixed.wrapping_mul(0xbf58476d1ce4e5b9);
                mixed ^= mixed >> 27;
                mixed = mixed.wrapping_mul(0x94d049bb133111eb);
                let trace = (mixed ^ (mixed >> 31)) % self.cardinality;
                self.pending = format!("{{\"metric\":\"request.duration\",\"attributes\":{{\"service\":\"checkout\",\"trace_id\":\"{trace}\"}}}}\n").into_bytes();
                self.remaining -= 1;
            }
            let take = (output.len() - written).min(self.pending.len());
            output[written..written + take].copy_from_slice(&self.pending[..take]);
            self.pending.drain(..take);
            written += take;
        }
        Ok(written)
    }
}
