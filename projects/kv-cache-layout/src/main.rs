use clap::{Parser, Subcommand};
use kv_cache_layout::{plan, Device, ElementFormat, Model, Placement};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "kv-cache-layout",
    about = "Plan quantized KV-cache block layouts"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Plan {
        #[arg(long)]
        input: Option<PathBuf>,
    },
    Sweep {
        #[arg(long)]
        input: Option<PathBuf>,
        #[arg(long, value_delimiter = ',')]
        block_tokens: Vec<u64>,
        #[arg(long, value_delimiter = ',')]
        formats: Vec<String>,
    },
}

#[derive(Serialize)]
struct SweepRow {
    block_tokens: u64,
    format: ElementFormat,
    placement: Placement,
    report: kv_cache_layout::Report,
}

fn read_input(path: Option<PathBuf>) -> Result<(Model, Device), Box<dyn std::error::Error>> {
    let bytes = if let Some(path) = path {
        std::fs::read(path)?
    } else {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        bytes
    };
    #[derive(serde::Deserialize)]
    struct Input {
        model: Model,
        device: Device,
    }
    let input: Input = serde_json::from_slice(&bytes)?;
    Ok((input.model, input.device))
}

fn parse_format(value: &str) -> Result<ElementFormat, String> {
    match value {
        "fp16" => Ok(ElementFormat::Fp16),
        "bf16" => Ok(ElementFormat::Bf16),
        "int8" => Ok(ElementFormat::Int8),
        "int4" => Ok(ElementFormat::Int4),
        _ => Err(format!("unknown format {value:?}")),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let (mut model, device) = match &cli.command {
        Command::Plan { input } | Command::Sweep { input, .. } => read_input(input.clone())?,
    };
    let value = match cli.command {
        Command::Plan { .. } => serde_json::json!({
            "contiguous": plan(&model, &device, Placement::Contiguous)?,
            "head_interleaved": plan(&model, &device, Placement::HeadInterleaved)?
        }),
        Command::Sweep {
            block_tokens,
            formats,
            ..
        } => {
            let sizes = if block_tokens.is_empty() {
                vec![model.block_tokens]
            } else {
                block_tokens
            };
            let formats = if formats.is_empty() {
                vec![model.format]
            } else {
                formats
                    .iter()
                    .map(|format| parse_format(format))
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut rows = Vec::new();
            for block_size in sizes {
                for format in &formats {
                    model.block_tokens = block_size;
                    model.format = *format;
                    for placement in [Placement::Contiguous, Placement::HeadInterleaved] {
                        rows.push(SweepRow {
                            block_tokens: block_size,
                            format: *format,
                            placement,
                            report: plan(&model, &device, placement)?,
                        });
                    }
                }
            }
            serde_json::to_value(rows)?
        }
    };
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
