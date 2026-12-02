use std::{
    error::Error,
    fs::File,
    io::{BufReader, Read, Write},
    time::Instant,
};
use streaming_csv_columnar::{scan, Field, Limits, Type};

fn main() {
    if let Err(e) = run() {
        eprintln!("csv-columnar: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().map(String::as_str) == Some("generate") {
        return generate(&args[1..]);
    }
    let mut path = None;
    let mut rows = 100_000usize;
    let mut seed = 7u64;
    let mut batch = 4096usize;
    let mut max_record = 1024 * 1024;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" => {
                i += 1;
                path = Some(args.get(i).ok_or("--input requires a path")?.clone())
            }
            "--rows" => {
                i += 1;
                rows = args.get(i).ok_or("--rows requires a number")?.parse()?
            }
            "--seed" => {
                i += 1;
                seed = args.get(i).ok_or("--seed requires a number")?.parse()?
            }
            "--batch-rows" => {
                i += 1;
                batch = args
                    .get(i)
                    .ok_or("--batch-rows requires a number")?
                    .parse()?
            }
            "--max-record-bytes" => {
                i += 1;
                max_record = args
                    .get(i)
                    .ok_or("--max-record-bytes requires a number")?
                    .parse()?
            }
            x => return Err(format!("unknown argument: {x}").into()),
        }
        i += 1;
    }
    let schema = vec![
        Field {
            name: "id".into(),
            kind: Type::I64,
            nullable: false,
        },
        Field {
            name: "score".into(),
            kind: Type::F64,
            nullable: false,
        },
        Field {
            name: "active".into(),
            kind: Type::Bool,
            nullable: false,
        },
        Field {
            name: "label".into(),
            kind: Type::String,
            nullable: true,
        },
    ];
    let mut corpus = Vec::new();
    if let Some(p) = path {
        let f = File::open(p)?;
        corpus = read_limited(f)?
    } else {
        let mut state = seed;
        for n in 0..rows {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let score = (state >> 32) % 10000;
            writeln!(
                &mut corpus,
                "{n},{:.3},{},label-{}",
                score as f64 / 1000.0,
                if state & 1 == 0 { "true" } else { "false" },
                state % 128
            )?;
        }
    }
    let start = Instant::now();
    let (stats, diagnostics) = scan(
        BufReader::new(corpus.as_slice()),
        &schema,
        &Limits {
            max_record_bytes: max_record,
            batch_rows: batch,
        },
        |_| {},
    )?;
    let elapsed = start.elapsed();
    let throughput = if elapsed.as_secs_f64() == 0.0 {
        0.0
    } else {
        stats.rows as f64 / elapsed.as_secs_f64()
    };
    let buffer_estimate = stats.rows as usize * (8 + 8 + 1 + std::mem::size_of::<Option<String>>());
    println!("mode=benchmark seed={seed} input_bytes={} rows={} records={} conversion_errors={} malformed_records={} batch_rows={batch} max_record_bytes={max_record} buffer_estimate_bytes={buffer_estimate} elapsed_us={} rows_per_second={throughput:.3}",corpus.len(),stats.rows,stats.records,stats.conversion_errors,stats.malformed_records,elapsed.as_micros());
    for d in diagnostics.iter().take(5) {
        println!(
            "diagnostic record={} column={} message={}",
            d.record, d.column, d.message
        );
    }
    Ok(())
}
fn read_limited<R: std::io::Read>(r: R) -> Result<Vec<u8>, std::io::Error> {
    let mut b = Vec::new();
    r.take(512 * 1024 * 1024).read_to_end(&mut b)?;
    Ok(b)
}
fn generate(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut out = std::io::stdout().lock();
    let mut rows = 100_000usize;
    let mut seed = 7u64;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rows" => {
                i += 1;
                rows = args.get(i).ok_or("--rows requires a number")?.parse()?
            }
            "--seed" => {
                i += 1;
                seed = args.get(i).ok_or("--seed requires a number")?.parse()?
            }
            x => return Err(format!("unknown generate argument: {x}").into()),
        }
        i += 1
    }
    let mut state = seed;
    for n in 0..rows {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        writeln!(
            out,
            "{n},{:.3},{},label-{}",
            ((state >> 32) % 10000) as f64 / 1000.0,
            if state & 1 == 0 { "true" } else { "false" },
            state % 128
        )?;
    }
    Ok(())
}
