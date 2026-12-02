use oci_rootfs_resolver::{resolve_layers, Limits};
use std::{env, fs::File, io::Read, path::PathBuf};

fn main() {
    if let Err(error) = run() {
        eprintln!("oci-rootfs-resolver: {error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mut paths = Vec::<PathBuf>::new();
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--max-archive-bytes") => {
                limits.archive_bytes = args
                    .next()
                    .ok_or("missing limit")?
                    .to_string_lossy()
                    .parse()?
            }
            Some("--max-expanded-bytes") => {
                limits.expanded_bytes = args
                    .next()
                    .ok_or("missing limit")?
                    .to_string_lossy()
                    .parse()?
            }
            Some("--max-entries") => {
                limits.entries = args
                    .next()
                    .ok_or("missing limit")?
                    .to_string_lossy()
                    .parse()?
            }
            Some("--max-layers") => {
                limits.layers = args
                    .next()
                    .ok_or("missing limit")?
                    .to_string_lossy()
                    .parse()?
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.is_empty() {
        return Err("usage: oci-rootfs-resolver [limits] LAYER.tar...".into());
    }
    let layers = paths
        .iter()
        .map(|path| read_bounded(path, limits.archive_bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let report = resolve_layers(&layers, &limits)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn read_bounded(path: &PathBuf, limit: u64) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} exceeds archive byte limit", path.display()).into());
    }
    Ok(bytes)
}
