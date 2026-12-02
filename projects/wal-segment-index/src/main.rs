use std::env;
use wal_segment_index::{Manifest, Record, Sampling, Segment, SparseIndex};

fn run() -> Result<(), String> {
    let mut records = 1000u64;
    let mut stride = 32usize;
    let mut budget = 4096u64;
    let mut seed = 1u64;
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--records" => {
                records = args
                    .next()
                    .ok_or("missing records")?
                    .parse()
                    .map_err(|_| "invalid records")?
            }
            "--stride" => {
                stride = args
                    .next()
                    .ok_or("missing stride")?
                    .parse()
                    .map_err(|_| "invalid stride")?
            }
            "--byte-budget" => {
                budget = args
                    .next()
                    .ok_or("missing byte budget")?
                    .parse()
                    .map_err(|_| "invalid budget")?
            }
            "--seed" => {
                seed = args
                    .next()
                    .ok_or("missing seed")?
                    .parse()
                    .map_err(|_| "invalid seed")?
            }
            "--help" | "-h" => {
                println!("Usage: wal-segment-index [--records N] [--stride N] [--byte-budget BYTES] [--seed N]");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    let mut x = seed;
    let mut ts = 0i64;
    let mut rs = Vec::new();
    for i in 0..records {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ts += (x % 9 + 1) as i64;
        rs.push(Record {
            sequence: i,
            timestamp: ts,
            offset: i * 128,
            length: 128,
        });
    }
    let m = Manifest {
        segments: vec![Segment {
            id: 0,
            start_sequence: 0,
            end_sequence: records.saturating_sub(1),
            byte_length: records * 128,
            records: rs,
        }],
    };
    m.validate().map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for (name, p) in [
        ("fixed_stride", Sampling::FixedStride(stride)),
        ("byte_budget", Sampling::ByteBudget(budget)),
    ] {
        let ix = SparseIndex::build(&m, p).map_err(|e| e.to_string())?;
        let mut total_steps = 0usize;
        let mut max_steps = 0usize;
        let mut total_io = 0u64;
        for i in 0..records {
            let q = ix.lookup_sequence(&m, i).ok_or("sequence lookup failed")?;
            let oracle = &m.segments[0].records[i as usize];
            if oracle.sequence != i
                || q.segment_id != 0
                || q.byte_start > oracle.offset
                || q.byte_end <= oracle.offset
            {
                return Err("oracle mismatch".into());
            }
            total_steps += q.scan_records;
            max_steps = max_steps.max(q.scan_records);
            total_io += q.io_bytes;
        }
        rows.push(format!("{{\"policy\":\"{name}\",\"index_entries\":{},\"index_memory_bytes\":{},\"queries\":{records},\"lookup_steps_total\":{total_steps},\"lookup_steps_max\":{max_steps},\"estimated_io_bytes_total\":{total_io}}}",ix.segments.iter().map(|s|s.entries.len()).sum::<usize>(),ix.memory_bytes()));
    }
    println!(
        "{{\"seed\":{seed},\"records\":{records},\"oracle\":\"passed\",\"results\":[{}]}}",
        rows.join(",")
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2)
    }
}
