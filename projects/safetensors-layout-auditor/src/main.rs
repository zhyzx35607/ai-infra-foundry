use safetensors_layout_auditor::{audit, Limits};
use std::fs::File;
use std::io::{self, BufReader};
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut limits = Limits::default();
    let mut input = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-header-bytes" => {
                limits.max_header_bytes = args.next().ok_or("missing header limit")?.parse()?
            }
            "--max-tensors" => {
                limits.max_tensors = args.next().ok_or("missing tensor limit")?.parse()?
            }
            "--max-rank" => limits.max_rank = args.next().ok_or("missing rank limit")?.parse()?,
            "--max-dimension" => {
                limits.max_dimension = args.next().ok_or("missing dimension limit")?.parse()?
            }
            "-h" | "--help" => {
                println!("Usage: safetensors-layout-auditor [OPTIONS] <FILE|->\nOptions: --max-header-bytes N --max-tensors N --max-rank N --max-dimension N");
                return Ok(());
            }
            _ if input.is_none() => input = Some(arg),
            _ => return Err(format!("unexpected argument: {arg}").into()),
        }
    }
    let input = input.ok_or("expected a file path or - for stdin")?;
    let reader: Box<dyn io::Read> = if input == "-" {
        Box::new(io::stdin().lock())
    } else {
        Box::new(BufReader::new(File::open(PathBuf::from(input))?))
    };
    match audit(reader, limits) {
        Ok(report) => {
            println!("{}", serde_json::to_string(&report)?);
            if !report.valid {
                std::process::exit(1);
            }
        }
        Err(error) => {
            let (code, offset) = match &error {
                safetensors_layout_auditor::AuditError::Invalid(c, n) => (*c, Some(*n)),
                safetensors_layout_auditor::AuditError::Limit(_, offset) => {
                    ("LIMIT_EXCEEDED", Some(*offset))
                }
                safetensors_layout_auditor::AuditError::Io(_) => ("IO_ERROR", None),
            };
            let value = serde_json::json!({"valid":false,"diagnostics":[{"code":code,"severity":"error","offset":offset,"tensor":null,"message":error.to_string()}]});
            println!("{}", serde_json::to_string(&value)?);
            std::process::exit(1);
        }
    }
    Ok(())
}
