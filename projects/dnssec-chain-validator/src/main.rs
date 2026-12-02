use dnssec_chain_validator::{chain, records};
use std::{env, fs, process};

const MAX_EVIDENCE_BYTES: u64 = 16 * 1024 * 1024;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 6 || args[1] != "validate" {
        return Err("usage: dnssec-chain-validator validate <anchor-dnskey> <target-zone> <evidence-file> <unix-time>".into());
    }
    let anchor = records::parse_dnskey(&args[2])?;
    let target = &args[3];
    let now: u32 = args[5].parse()?;
    let mut evidence = chain::Evidence::default();
    let evidence_path = &args[4];
    if fs::metadata(evidence_path)?.len() > MAX_EVIDENCE_BYTES {
        return Err(format!("evidence file exceeds {MAX_EVIDENCE_BYTES} bytes").into());
    }
    let contents = fs::read_to_string(evidence_path)?;
    for (line_no, line) in contents.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        match records::parse_record(line) {
            Ok(records::Record::Dnskey(record)) => evidence.dnskeys.push(record),
            Ok(records::Record::Ds(record)) => evidence.ds.push(record),
            Ok(records::Record::Rrsig(record)) => evidence.signatures.push(record),
            Err(error) => return Err(format!("evidence line {}: {error}", line_no + 1).into()),
        }
    }
    let report = chain::validate(&anchor, target, &evidence, now);
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !report.trusted {
        process::exit(2);
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(1);
    }
}
