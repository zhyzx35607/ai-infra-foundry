use clap::{Parser, ValueEnum};
use quantization_auditor::{audit, Policy, Severity, Tensor};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Write},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(about = "Bounded offline JSONL quantization metadata auditor")]
struct Args {
    input: PathBuf,
    #[arg(long, default_value = "-")]
    report: PathBuf,
    #[arg(long, default_value_t = 1_048_576)]
    max_line_bytes: usize,
    #[arg(long, default_value_t = 100_000)]
    max_tensors: usize,
    #[arg(long, default_value_t = 16_777_216)]
    max_report_bytes: usize,
    #[arg(long, value_enum, default_value_t = Filter::All)]
    min_severity: Filter,
    #[arg(long)]
    require_quantization: bool,
    #[arg(long)]
    max_abs_range: Option<f64>,
    #[arg(long, value_delimiter = ',')]
    allowed_storage_dtypes: Vec<String>,
}
#[derive(Clone, Copy, ValueEnum)]
enum Filter {
    All,
    Warning,
    Error,
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(has_errors) => {
            if has_errors {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("quantization-auditor: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<bool, Box<dyn std::error::Error>> {
    if args.max_line_bytes == 0 || args.max_tensors == 0 || args.max_report_bytes == 0 {
        return Err("all size limits must be positive".into());
    }
    let input: Box<dyn io::Read> = if args.input.as_os_str() == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(&args.input)?)
    };
    let mut reader = BufReader::new(input);
    let mut tensors = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        if line.len() > args.max_line_bytes {
            return Err(format!(
                "input line exceeds --max-line-bytes ({})",
                args.max_line_bytes
            )
            .into());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if tensors.len() >= args.max_tensors {
            return Err(format!("input exceeds --max-tensors ({})", args.max_tensors).into());
        }
        tensors.push(
            serde_json::from_slice::<Tensor>(&line)
                .map_err(|e| format!("invalid JSONL record {}: {e}", tensors.len() + 1))?,
        );
    }
    let policy = Policy {
        require_quantization: args.require_quantization,
        max_abs_range: args.max_abs_range,
        allowed_storage_dtypes: args.allowed_storage_dtypes,
    };
    let mut report = audit(&tensors, &policy);
    report.diagnostics.retain(|d| match args.min_severity {
        Filter::All => true,
        Filter::Warning => true,
        Filter::Error => d.severity == Severity::Error,
    });
    let mut bytes = serde_json::to_vec(&report)?;
    bytes.push(b'\n');
    if bytes.len() > args.max_report_bytes {
        return Err(format!(
            "report exceeds --max-report-bytes ({})",
            args.max_report_bytes
        )
        .into());
    }
    let mut output: Box<dyn Write> = if args.report.as_os_str() == "-" {
        Box::new(io::stdout())
    } else {
        Box::new(File::create(&args.report)?)
    };
    output.write_all(&bytes)?;
    Ok(report
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error))
}
