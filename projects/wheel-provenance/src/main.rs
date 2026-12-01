use clap::Parser;
use std::{fs, path::PathBuf, process};
use wheel_provenance::{audit, Limits, ProvenanceInput};

#[derive(Parser)]
#[command(about = "Bounded Python wheel metadata and provenance auditor")]
struct Args {
    wheel: PathBuf,
    #[arg(long)]
    provenance: Option<PathBuf>,
    #[arg(long, default_value_t=128<<20)]
    max_compressed: u64,
    #[arg(long, default_value_t=512<<20)]
    max_uncompressed: u64,
    #[arg(long, default_value_t = 4096)]
    max_entries: usize,
    #[arg(long, default_value_t = 1024)]
    max_path: usize,
    #[arg(long, default_value_t = 200)]
    max_ratio: u64,
}
fn main() {
    let a = Args::parse();
    let result = (|| -> Result<_, String> {
        let data = fs::read(&a.wheel).map_err(|e| e.to_string())?;
        let prov = match a.provenance {
            Some(p) => Some(
                serde_json::from_slice::<ProvenanceInput>(&fs::read(p).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?,
            ),
            None => None,
        };
        Ok(audit(
            a.wheel.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            &data,
            &Limits {
                compressed_bytes: a.max_compressed,
                uncompressed_bytes: a.max_uncompressed,
                entries: a.max_entries,
                path_bytes: a.max_path,
                ratio: a.max_ratio,
            },
            prov.as_ref(),
        ))
    })();
    match result {
        Ok(r) => {
            println!("{}", serde_json::to_string(&r).unwrap());
            if !r.findings.is_empty() {
                process::exit(2)
            }
        }
        Err(e) => {
            println!(
                "{{\"code\":\"INPUT_ERROR\",\"message\":{}}}",
                serde_json::to_string(&e).unwrap()
            );
            process::exit(2)
        }
    }
}
