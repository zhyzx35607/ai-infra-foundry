use std::{env, fs::File, process::ExitCode};
use wal_recovery_auditor::{audit, ByteOrder, Checksum, Format, Limits};

fn main() -> ExitCode {
    let mut format = Format::default();
    let mut limits = Limits::default();
    let mut path = None;
    let mut json = false;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let value =
            |args: &mut std::iter::Skip<std::env::Args>, name: &str| -> Result<String, String> {
                args.next()
                    .ok_or_else(|| format!("{name} requires a value"))
            };
        let parsed = match arg.as_str() {
            "--json" => {
                json = true;
                Ok(())
            }
            "--length-bytes" => value(&mut args, &arg)
                .and_then(|v| v.parse().map_err(|_| "invalid length width".into()))
                .map(|v| format.length_bytes = v),
            "--sequence-bytes" => value(&mut args, &arg)
                .and_then(|v| v.parse().map_err(|_| "invalid sequence width".into()))
                .map(|v| format.sequence_bytes = v),
            "--max-record-bytes" => value(&mut args, &arg)
                .and_then(|v| v.parse().map_err(|_| "invalid record limit".into()))
                .map(|v| format.max_record_bytes = v),
            "--max-file-bytes" => value(&mut args, &arg)
                .and_then(|v| v.parse().map_err(|_| "invalid file limit".into()))
                .map(|v| limits.max_file_bytes = v),
            "--max-records" => value(&mut args, &arg)
                .and_then(|v| v.parse().map_err(|_| "invalid record count".into()))
                .map(|v| limits.max_records = v),
            "--checksum" => value(&mut args, &arg).and_then(|v| match v.as_str() {
                "crc32" => {
                    format.checksum = Checksum::Crc32;
                    Ok(())
                }
                "fnv1a32" => {
                    format.checksum = Checksum::Fnv1a32;
                    Ok(())
                }
                _ => Err("checksum must be crc32 or fnv1a32".into()),
            }),
            "--endian" => value(&mut args, &arg).and_then(|v| match v.as_str() {
                "big" => {
                    format.byte_order = ByteOrder::BigEndian;
                    Ok(())
                }
                "little" => {
                    format.byte_order = ByteOrder::LittleEndian;
                    Ok(())
                }
                _ => Err("endian must be big or little".into()),
            }),
            "--help" | "-h" => {
                println!("Usage: wal-recovery-auditor [--json] [--length-bytes N] [--sequence-bytes N] [--max-record-bytes N] [--max-file-bytes N] [--max-records N] [--checksum crc32|fnv1a32] [--endian big|little] <log>");
                return ExitCode::SUCCESS;
            }
            _ if path.is_none() => {
                path = Some(arg);
                Ok(())
            }
            _ => Err(format!("unexpected argument: {arg}")),
        };
        if let Err(error) = parsed {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    }
    let Some(path) = path else {
        eprintln!("missing log path");
        return ExitCode::from(2);
    };
    match File::open(path)
        .map_err(|e| e.to_string())
        .and_then(|f| audit(f, format, limits).map_err(|e| e.to_string()))
    {
        Ok(report) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).expect("serialize report")
                );
            } else {
                println!(
                    "{}: {} records preserved (prefix {} bytes). {}",
                    report.classification,
                    report.valid_records,
                    report.valid_prefix_bytes,
                    report.detail
                );
                println!(
                    "Repair plan: {} at {:?}; operator decision required: {}",
                    report.repair_plan.action,
                    report.repair_plan.verified_truncation_offset,
                    report.repair_plan.requires_operator_decision
                );
            }
            if matches!(
                report.classification.as_str(),
                "clean_eof" | "torn_final_header" | "torn_final_payload"
            ) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
