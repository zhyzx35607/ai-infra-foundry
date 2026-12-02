use llm_tool_router::{route, RegistrySnapshot, RouteRequest, RouterConfig};
use std::io::{self, Read};

const MAX_INPUT_BYTES: u64 = 4 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let snapshot_path = args
        .next()
        .ok_or("usage: llm-tool-router SNAPSHOT.json REQUEST.json [CONFIG.json]")?;
    let request_path = args.next().ok_or("missing REQUEST.json")?;
    let config_path = args.next();
    if args.next().is_some() {
        return Err("too many arguments".into());
    }
    let snapshot: RegistrySnapshot = serde_json::from_str(&read_input(&snapshot_path)?)?;
    let request: RouteRequest = serde_json::from_str(&read_input(&request_path)?)?;
    let config: RouterConfig = match config_path {
        Some(path) => serde_json::from_str(&read_input(&path)?)?,
        None => RouterConfig::default(),
    };
    let outcome = route(&snapshot, &request, &config)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &outcome)?;
    println!();
    Ok(())
}

fn read_input(path: &str) -> io::Result<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "input exceeds 4 MiB limit",
        ));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
