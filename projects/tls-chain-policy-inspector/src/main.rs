use std::{env, path::PathBuf, process::ExitCode};
use tls_chain_policy_inspector::{inspect, load_certificates, Policy};

fn main() -> ExitCode {
    match run() {
        Ok((report, status)) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("report serializes")
            );
            if status {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(e) => {
            eprintln!("tls-chain-policy-inspector: {e}");
            ExitCode::from(64)
        }
    }
}

fn run() -> Result<(tls_chain_policy_inspector::Report, bool), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut chain = None;
    let mut roots = None;
    let mut hostname = None;
    let mut now = None;
    let mut min_rsa_bits = 2048usize;
    let mut allow_sha1 = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} requires a value"));
        match arg.as_str() {
            "--chain" => chain = Some(PathBuf::from(value()?)),
            "--roots" => roots = Some(PathBuf::from(value()?)),
            "--hostname" => hostname = Some(value()?),
            "--time" => now = Some(value()?.parse::<u64>()?),
            "--min-rsa-bits" => min_rsa_bits = value()?.parse()?,
            "--allow-sha1" => allow_sha1 = true,
            "--help" | "-h" => {
                println!("Usage: tls-chain-policy-inspector --chain FILE --roots FILE --hostname DNS [--time UNIX] [--min-rsa-bits N] [--allow-sha1]");
                return Err("help requested".into());
            }
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    let chain = load_certificates(&chain.ok_or("--chain is required")?)?;
    let roots = load_certificates(&roots.ok_or("--roots is required")?)?;
    let hostname = hostname.ok_or("--hostname is required")?;
    let now_unix = match now {
        Some(t) => t,
        None => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
    };
    let report = inspect(
        &chain,
        &roots,
        &Policy {
            now_unix,
            hostname,
            min_rsa_bits,
            allow_sha1,
        },
    )?;
    let good = report.trusted && report.hostname_valid && report.findings.is_empty();
    Ok((report, good))
}
