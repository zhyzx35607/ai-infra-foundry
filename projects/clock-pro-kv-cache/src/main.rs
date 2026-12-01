use clock_pro_kv_cache::Cache;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Operation {
    Get {
        key: String,
    },
    Put {
        key: String,
        value: String,
        #[serde(default = "one")]
        weight: usize,
    },
    Remove {
        key: String,
    },
    Resize {
        capacity: usize,
    },
}
fn one() -> usize {
    1
}
#[derive(Serialize)]
struct Output {
    result: String,
    value: Option<String>,
    len: usize,
    used: usize,
    ghosts: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let capacity = args
        .next()
        .unwrap_or_else(|| "1024".into())
        .parse::<usize>()?;
    let shards = args
        .next()
        .unwrap_or_else(|| "16".into())
        .parse::<usize>()?;
    let cache = Cache::<String, String>::new(shards, capacity, capacity.max(1));
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let op: Operation = serde_json::from_str(&line)?;
        let (result, value) = match op {
            Operation::Get { key } => match cache.get(&key) {
                Some(v) => ("hit".to_string(), Some(v)),
                None => ("miss".to_string(), None),
            },
            Operation::Put { key, value, weight } => (
                if cache.put(key, value, weight) {
                    "admitted"
                } else {
                    "rejected"
                }
                .to_string(),
                None,
            ),
            Operation::Remove { key } => (
                if cache.remove(&key) {
                    "removed"
                } else {
                    "absent"
                }
                .to_string(),
                None,
            ),
            Operation::Resize { capacity } => {
                cache.resize(capacity);
                ("resized".into(), None)
            }
        };
        let m = cache.metrics();
        println!(
            "{}",
            serde_json::to_string(&Output {
                result,
                value,
                len: cache.len(),
                used: cache.used(),
                ghosts: cache.ghost_count(),
                hits: m.hits,
                misses: m.misses,
                evictions: m.evictions
            })?
        );
    }
    Ok(())
}
