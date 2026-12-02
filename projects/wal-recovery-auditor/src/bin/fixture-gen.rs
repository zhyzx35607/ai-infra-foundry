use std::{env, fs, process::ExitCode};
use wal_recovery_auditor::{encode_record, ByteOrder, Checksum, Format};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("Usage: wal-fixture-gen <output-dir> <record-count>");
        return ExitCode::from(2);
    }
    let count: usize = match args[1].parse() {
        Ok(n) if n > 0 => n,
        _ => {
            eprintln!("record-count must be positive");
            return ExitCode::from(2);
        }
    };
    if let Err(error) = generate(&args[0], count) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn generate(directory: &str, count: usize) -> Result<(), Box<dyn std::error::Error>> {
    let format = Format {
        length_bytes: 4,
        sequence_bytes: 8,
        checksum_bytes: 4,
        checksum: Checksum::Crc32,
        byte_order: ByteOrder::BigEndian,
        max_record_bytes: 4096,
    };
    fs::create_dir_all(directory)?;
    let records: Vec<Vec<u8>> = (1..=count)
        .map(|seq| {
            encode_record(
                seq as u64,
                format!("fixture-record-{seq}").as_bytes(),
                format,
            )
        })
        .collect::<Result<_, _>>()?;
    let complete: Vec<u8> = records.iter().flatten().copied().collect();
    fs::write(format!("{directory}/clean.wal"), &complete)?;
    for cut in 0..=complete.len() {
        fs::write(
            format!("{directory}/truncate-{cut:06}.wal"),
            &complete[..cut],
        )?;
    }
    if count >= 3 {
        let starts: Vec<usize> = records
            .iter()
            .scan(0usize, |at, record| {
                let start = *at;
                *at += record.len();
                Some(start)
            })
            .collect();
        let mut interior = complete.clone();
        interior[starts[1] + 13] ^= 0x40;
        fs::write(
            format!("{directory}/interior-checksum-corruption.wal"),
            interior,
        )?;
        let mut gap = Vec::new();
        gap.extend_from_slice(&records[0]);
        gap.extend_from_slice(&encode_record(3, b"sequence-gap", format)?);
        fs::write(format!("{directory}/sequence-gap.wal"), gap)?;
    }
    let manifest = serde_json::json!({"format":"4-byte big-endian length, 8-byte big-endian sequence, payload, CRC-32","records":count,"record_bytes":complete.len(),"truncation_fixtures":complete.len()+1,"corruptions":["interior-checksum-corruption.wal","sequence-gap.wal"]});
    fs::write(
        format!("{directory}/manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}
