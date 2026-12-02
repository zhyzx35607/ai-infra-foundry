use binary_delta_planner::{Config, Manifest};
use std::{env, fs::File, io, path::PathBuf};

fn usage() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput,"usage: binary-delta-planner plan SOURCE TARGET MANIFEST PAYLOAD [--min N --target N --max N --buffer N] | apply SOURCE MANIFEST PAYLOAD OUTPUT [--buffer N]")
}
fn number(s: &str) -> io::Result<usize> {
    s.parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid size: {s}")))
}
fn options(args: &[String], mut cfg: Config, apply: bool) -> io::Result<Config> {
    let mut i = 0;
    while i < args.len() {
        if i + 1 >= args.len() {
            return Err(usage());
        }
        let n = number(&args[i + 1])?;
        match args[i].as_str() {
            "--min" if !apply => cfg.min = n,
            "--target" if !apply => cfg.target = n,
            "--max" if !apply => cfg.max = n,
            "--buffer" => cfg.buffer = n,
            _ => return Err(usage()),
        }
        i += 2;
    }
    if apply {
        if cfg.buffer == 0 {
            return Err(usage());
        }
        Ok(cfg)
    } else {
        cfg.validate()
    }
}
fn run() -> io::Result<()> {
    let a: Vec<String> = env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("plan") if a.len() >= 5 => {
            let c = options(&a[5..], Config::default(), false)?;
            let m = binary_delta_planner::plan(
                &PathBuf::from(&a[1]),
                &PathBuf::from(&a[2]),
                &PathBuf::from(&a[3]),
                &PathBuf::from(&a[4]),
                c,
            )?;
            println!(
                "planned {} operations, {} payload bytes",
                m.operations.len(),
                m.estimated_transfer_bytes
            )
        }
        Some("apply") if a.len() >= 5 => {
            let c = options(&a[5..], Config::default(), true)?;
            let m: Manifest = serde_json::from_reader(File::open(&a[2])?)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            binary_delta_planner::apply(
                &PathBuf::from(&a[1]),
                &m,
                &PathBuf::from(&a[3]),
                &PathBuf::from(&a[4]),
                c.buffer,
            )?;
            println!("verified {} bytes", m.target_len)
        }
        _ => return Err(usage()),
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
