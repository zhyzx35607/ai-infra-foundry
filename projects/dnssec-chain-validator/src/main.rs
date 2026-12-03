use dnssec_chain_validator::{chain, records};
use std::{env, fs, io::Read, process};

const MAX_EVIDENCE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_EVIDENCE_RECORDS: usize = 100_000;

fn parse_evidence(contents: &str) -> Result<chain::Evidence, String> {
    let mut evidence = chain::Evidence::default();
    let mut logical = String::new();
    let mut depth = 0u8;
    let mut start_line = 0usize;
    let mut record_count = 0usize;

    for (line_index, line) in contents.lines().enumerate() {
        let line_number = line_index + 1;
        let content = line.split(';').next().unwrap_or_default().trim();
        if content.is_empty() {
            continue;
        }
        if logical.is_empty() {
            start_line = line_number;
        }
        if logical
            .len()
            .checked_add(content.len())
            .and_then(|length| length.checked_add(1))
            .is_none_or(|length| length > records::MAX_RECORD_BYTES)
        {
            return Err(format!(
                "evidence line {start_line}: record exceeds {} bytes",
                records::MAX_RECORD_BYTES
            ));
        }
        for character in content.chars() {
            match character {
                '(' => {
                    depth = depth
                        .checked_add(1)
                        .filter(|level| *level <= 1)
                        .ok_or_else(|| {
                            format!(
                                "evidence line {line_number}: nested parentheses are not supported"
                            )
                        })?;
                }
                ')' => {
                    depth = depth.checked_sub(1).ok_or_else(|| {
                        format!("evidence line {line_number}: unmatched closing parenthesis")
                    })?;
                }
                _ => {}
            }
        }
        logical.push(' ');
        logical.push_str(content);
        if depth == 0 {
            let record = records::parse_record(&logical)
                .map_err(|error| format!("evidence line {start_line}: {error}"))?;
            record_count += 1;
            if record_count > MAX_EVIDENCE_RECORDS {
                return Err(format!(
                    "evidence exceeds the limit of {MAX_EVIDENCE_RECORDS} records"
                ));
            }
            match record {
                records::Record::Dnskey(record) => evidence.dnskeys.push(record),
                records::Record::Ds(record) => evidence.ds.push(record),
                records::Record::Rrsig(record) => evidence.signatures.push(record),
            }
            logical.clear();
        }
    }
    if depth != 0 {
        return Err(format!(
            "evidence line {start_line}: unclosed parenthesized record"
        ));
    }
    if !logical.is_empty() {
        return Err(format!(
            "evidence line {start_line}: incomplete record (parenthesized data must close with ')')"
        ));
    }
    Ok(evidence)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 6 || args[1] != "validate" {
        return Err("usage: dnssec-chain-validator validate <anchor-dnskey> <target-zone> <evidence-file> <unix-time>".into());
    }
    let anchor = records::parse_dnskey(&args[2])?;
    let target = &args[3];
    let now: u32 = args[5].parse()?;
    let evidence_path = &args[4];
    if fs::metadata(evidence_path)?.len() > MAX_EVIDENCE_BYTES {
        return Err(format!("evidence file exceeds {MAX_EVIDENCE_BYTES} bytes").into());
    }
    let file = fs::File::open(evidence_path)?;
    let mut contents = String::new();
    file.take(MAX_EVIDENCE_BYTES + 1)
        .read_to_string(&mut contents)?;
    if contents.len() as u64 > MAX_EVIDENCE_BYTES {
        return Err(format!("evidence file exceeds {MAX_EVIDENCE_BYTES} bytes").into());
    }
    let evidence = parse_evidence(&contents)?;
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

#[cfg(test)]
mod tests {
    use super::parse_evidence;

    #[test]
    fn reads_folded_records_and_rejects_unclosed_groups() {
        let evidence = parse_evidence(
            "; captured evidence\nexample. 3600 IN DNSKEY 257 3 15 (\nAQID\nBA==\n) ; public key\n",
        )
        .unwrap();
        assert_eq!(evidence.dnskeys.len(), 1);
        assert_eq!(evidence.dnskeys[0].public_key, [1, 2, 3, 4]);
        assert!(parse_evidence("example. DNSKEY 257 3 15 (\nAQID\n")
            .unwrap_err()
            .contains("unclosed parenthesized record"));
    }
}
