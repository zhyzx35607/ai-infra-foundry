use model_weight_shard_planner::{parse_inventory, plan, write_json, Strategy};
use std::{env, io::Cursor, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    let count: usize = args
        .get(1)
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(100_000);
    let seed: u64 = args.get(2).map(|s| s.parse()).transpose()?.unwrap_or(1729);
    let mut state = seed;
    let mut input = String::from("{\"schema_version\":1,\"alignment_bytes\":64}\n");
    for i in 0..count {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bytes = 1 + (state % 1_048_576);
        input.push_str(&format!(
            "{{\"name\":\"tensor_{i:08}\",\"dimensions\":[{bytes}],\"dtype\":\"u8\"}}\n"
        ));
    }
    let start = Instant::now();
    let (_, tensors) = parse_inventory(Cursor::new(input))?;
    let parse_ms = start.elapsed().as_millis();
    let start = Instant::now();
    let manifest = plan(&tensors, 64, 64 * 1024 * 1024, Strategy::Balanced, 32)?;
    let plan_ms = start.elapsed().as_millis();
    let mut bytes = Vec::new();
    write_json(&manifest, &mut bytes)?;
    let first = bytes;
    let second_manifest = plan(&tensors, 64, 64 * 1024 * 1024, Strategy::Balanced, 32)?;
    let mut second = Vec::new();
    write_json(&second_manifest, &mut second)?;
    if first != second {
        return Err("repeated manifests differ".into());
    }
    println!("seed={seed} tensors={count} shards={} manifest_bytes={} parse_ms={parse_ms} plan_ms={plan_ms} deterministic=true peak_rss_note=inventory+manifest buffers",manifest.shards.len(),first.len());
    Ok(())
}
