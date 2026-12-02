use dns_cache_simulator::{simulate, Config, Eviction, Trace};
use std::{
    fs,
    io::{self, Read, Write},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let input = args
        .windows(2)
        .find(|w| w[0] == "--input")
        .map(|w| fs::read_to_string(&w[1]))
        .transpose()?
        .unwrap_or_else(|| {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s).expect("read stdin");
            s
        });
    let trace: Trace = serde_json::from_str(&input)?;
    let capacity = args
        .windows(2)
        .find(|w| w[0] == "--capacity")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(1024);
    let policy = args
        .windows(2)
        .find(|w| w[0] == "--policy")
        .map(|w| w[1].as_str())
        .unwrap_or("both");
    let policies: Vec<Eviction> = match policy {
        "lru" => vec![Eviction::Lru],
        "fifo" => vec![Eviction::Fifo],
        "both" => vec![Eviction::Lru, Eviction::Fifo],
        _ => return Err("policy must be lru, fifo, or both".into()),
    };
    let mut out = io::stdout().lock();
    for eviction in policies {
        let metrics = simulate(&trace, &Config { capacity, eviction });
        let name = match eviction {
            Eviction::Lru => "lru",
            Eviction::Fifo => "fifo",
        };
        writeln!(
            out,
            "{}",
            serde_json::json!({"schema_version":1,"policy":name,"capacity":capacity,"metrics":metrics})
        )?;
    }
    Ok(())
}
