use std::env;
use std::fs::File;
use std::io::Read;
use std::process::ExitCode;
use tls_resumption_analyzer::{
    LatencyOverrides, Policy, Workload, MAX_CACHE_CAPACITY, MAX_INPUT_BYTES, MAX_POLICIES,
    MAX_TTL_MS,
};

const DEFAULT_CAPACITIES: &str = "1000";
const DEFAULT_TTLS_MS: &str = "300000";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let Some(input_path) = args.next() else {
        return Err(usage().into());
    };
    if input_path == "--help" || input_path == "-h" {
        println!("{}", usage());
        return Ok(());
    }

    let mut capacities = DEFAULT_CAPACITIES.to_string();
    let mut ttls_ms = DEFAULT_TTLS_MS.to_string();
    let mut full_setup_ms = None;
    let mut resumed_setup_ms = None;
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}\n{}", usage()))?;
        match flag.as_str() {
            "--capacities" => capacities = value,
            "--ttls-ms" => ttls_ms = value,
            "--full-setup-ms" => {
                full_setup_ms = Some(parse_bounded_u32(&value, "full setup latency")?)
            }
            "--resumed-setup-ms" => {
                resumed_setup_ms = Some(parse_bounded_u32(&value, "resumed setup latency")?)
            }
            _ => return Err(format!("unknown option {flag}\n{}", usage())),
        }
    }

    let capacities = parse_list(&capacities, "capacity", MAX_CACHE_CAPACITY)?;
    let ttls_ms = parse_list_u64(&ttls_ms, "TTL", MAX_TTL_MS)?;
    if capacities.len().saturating_mul(ttls_ms.len()) > MAX_POLICIES {
        return Err(format!("policy sweep exceeds {MAX_POLICIES} combinations"));
    }
    let policies = capacities
        .iter()
        .flat_map(|capacity| {
            ttls_ms.iter().map(move |ttl_ms| Policy {
                capacity: *capacity,
                ttl_ms: *ttl_ms,
            })
        })
        .collect::<Vec<_>>();

    let mut input = Vec::new();
    File::open(&input_path)
        .map_err(|error| format!("cannot open {input_path}: {error}"))?
        .take(u64::try_from(MAX_INPUT_BYTES + 1).expect("input bound fits u64"))
        .read_to_end(&mut input)
        .map_err(|error| format!("cannot read {input_path}: {error}"))?;
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} bytes"));
    }
    let json =
        std::str::from_utf8(&input).map_err(|error| format!("input is not UTF-8: {error}"))?;
    let workload = Workload::from_json(json).map_err(|error| error.to_string())?;
    let report = workload
        .compare_policies(
            &policies,
            LatencyOverrides {
                full_setup_ms,
                resumed_setup_ms,
            },
        )
        .map_err(|error| error.to_string())?;
    let output = serde_json::to_string_pretty(&report)
        .map_err(|error| format!("cannot serialize report: {error}"))?;
    println!("{output}");
    Ok(())
}

fn parse_list(value: &str, name: &str, max: usize) -> Result<Vec<usize>, String> {
    let values = value
        .split(',')
        .map(|part| {
            let parsed: usize = part
                .parse()
                .map_err(|_| format!("invalid {name} value {part:?}"))?;
            if parsed == 0 || parsed > max {
                return Err(format!("{name} must be in 1..={max}"));
            }
            Ok(parsed)
        })
        .collect::<Result<Vec<_>, _>>()?;
    ensure_unique(&values, name)?;
    Ok(values)
}

fn parse_list_u64(value: &str, name: &str, max: u64) -> Result<Vec<u64>, String> {
    let values = value
        .split(',')
        .map(|part| {
            let parsed: u64 = part
                .parse()
                .map_err(|_| format!("invalid {name} value {part:?}"))?;
            if parsed == 0 || parsed > max {
                return Err(format!("{name} must be in 1..={max}"));
            }
            Ok(parsed)
        })
        .collect::<Result<Vec<_>, _>>()?;
    ensure_unique(&values, name)?;
    Ok(values)
}

fn ensure_unique<T: Eq>(values: &[T], name: &str) -> Result<(), String> {
    for (index, value) in values.iter().enumerate() {
        if values[..index].contains(value) {
            return Err(format!("duplicate {name} value"));
        }
    }
    Ok(())
}

fn parse_bounded_u32(value: &str, name: &str) -> Result<u32, String> {
    let parsed: u32 = value
        .parse()
        .map_err(|_| format!("invalid {name}: {value:?}"))?;
    if parsed > tls_resumption_analyzer::MAX_SETUP_LATENCY_MS {
        return Err(format!(
            "{name} must be at most {} ms",
            tls_resumption_analyzer::MAX_SETUP_LATENCY_MS
        ));
    }
    Ok(parsed)
}

fn usage() -> &'static str {
    "Usage: tls-resumption-analyzer WORKLOAD.json [--capacities N[,N...]] [--ttls-ms N[,N...]] [--full-setup-ms N] [--resumed-setup-ms N]\n\
Sweeps the capacity x TTL grid in input order and emits a deterministic JSON comparison report.\n\
Latency overrides replace the empirical means from the recorded full/resumed event classes."
}
