use bitmap_index_engine::{Bitmap, BitmapIndex, ColumnData};
use std::time::Instant;

fn arg<T: std::str::FromStr>(args: &[String], at: usize, name: &str) -> Result<T, String> {
    args.get(at)
        .ok_or_else(|| format!("missing {name}"))?
        .parse()
        .map_err(|_| format!("invalid {name}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("bench") {
        return Err(
            "usage: bitmap-index-engine bench [rows=100000] [queries=1000] [seed=42]".into(),
        );
    }
    let rows: usize = arg(&args, 2, "rows")?;
    let queries: usize = arg(&args, 3, "queries")?;
    let seed: u64 = arg(&args, 4, "seed")?;
    if rows > u32::MAX as usize {
        return Err("rows must fit in u32 row identifiers".into());
    }
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 32) as u32
    };
    let mut categories = Vec::with_capacity(rows);
    let mut integers = Vec::with_capacity(rows);
    for _ in 0..rows {
        let x = next();
        categories.push((x % 128 != 0).then(|| format!("c{}", x % 64)));
        integers.push((x % 97 != 0).then_some((x % 1000) as i64));
    }
    let build_start = Instant::now();
    let index = BitmapIndex::build([
        (
            "category".into(),
            ColumnData::Categories(categories.clone()),
        ),
        ("number".into(), ColumnData::Integers(integers.clone())),
    ])
    .map_err(|e| e.to_string())?;
    let build_time = build_start.elapsed();
    let left = index.lookup("category", "c7").map_err(|e| e.to_string())?;
    let right = index.lookup("number", "42").map_err(|e| e.to_string())?;
    let reference: Vec<u32> = (0..rows)
        .filter(|&i| categories[i].as_deref() == Some("c7") && integers[i] == Some(42))
        .map(|i| i as u32)
        .collect();
    let query_start = Instant::now();
    let mut checksum = 0usize;
    for _ in 0..queries {
        checksum = checksum.wrapping_add(left.and(right).len());
    }
    let query_time = query_start.elapsed();
    let result = left.and(right);
    if result.values() != reference {
        return Err("bitmap query differs from scalar reference".into());
    }
    let bitmap = Bitmap::from_values(result.values());
    if Bitmap::deserialize(&bitmap.serialize()).map_err(|e| e.to_string())? != bitmap {
        return Err("serialized bitmap round trip failed".into());
    }
    let encoded_bytes = index.columns_encoded_bytes();
    let throughput = if query_time.as_secs_f64() == 0.0 {
        f64::INFINITY
    } else {
        queries as f64 / query_time.as_secs_f64()
    };
    println!("rows={rows} queries={queries} seed={seed} build_ms={:.3} query_ops_per_sec={throughput:.0} encoded_bytes={encoded_bytes} matches={} checksum={checksum} verified=true",build_time.as_secs_f64()*1000.0,result.len());
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
