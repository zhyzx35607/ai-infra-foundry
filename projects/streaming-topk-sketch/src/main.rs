use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    error::Error,
    io::{self, BufRead},
};
use streaming_topk_sketch::{Config, Sketch};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Operation {
    Create {
        id: String,
        config: Config,
    },
    Update {
        id: String,
        item: String,
        weight: Option<u64>,
    },
    Merge {
        into: String,
        from: String,
    },
    Query {
        id: String,
        k: usize,
    },
    Sweep {
        seed: u64,
        events: usize,
        #[serde(default = "default_capacity")]
        capacity: usize,
    },
}

fn default_capacity() -> usize {
    64
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut sketches: HashMap<String, Sketch> = HashMap::new();
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let operation: Operation = serde_json::from_str(&line)?;
        let result = match operation {
            Operation::Create { id, config } => {
                sketches.insert(id.clone(), Sketch::new(config)?);
                json!({"op":"created","id":id})
            }
            Operation::Update { id, item, weight } => {
                sketches
                    .get_mut(&id)
                    .ok_or("unknown sketch id")?
                    .update(&item, weight.unwrap_or(1))?;
                json!({"op":"updated","id":id})
            }
            Operation::Merge { into, from } => {
                let source = sketches
                    .get(&from)
                    .ok_or("unknown source sketch id")?
                    .clone();
                sketches
                    .get_mut(&into)
                    .ok_or("unknown destination sketch id")?
                    .merge(&source)?;
                json!({"op":"merged","into":into,"from":from})
            }
            Operation::Query { id, k } => {
                let sketch = sketches.get(&id).ok_or("unknown sketch id")?;
                let config = sketch.config();
                json!({"op":"query","id":id,"total_weight":sketch.total_weight(),"epsilon":config.epsilon(),"delta":config.delta(),"top_k":sketch.top_k(k)})
            }
            Operation::Sweep {
                seed,
                events,
                capacity,
            } => serde_json::to_value(run_sweep(seed, events, capacity)?)?,
        };
        println!("{}", serde_json::to_string(&result)?);
    }
    Ok(())
}

fn run_sweep(seed: u64, events: usize, capacity: usize) -> Result<Value, Box<dyn Error>> {
    if events == 0 || events > 2_000_000 {
        return Err("sweep events must be in 1..=2000000".into());
    }
    if capacity == 0 {
        return Err("sweep capacity must be positive".into());
    }
    let configs = [
        (0.1, 0.1, capacity),
        (0.05, 0.05, capacity),
        (0.01, 0.01, capacity),
    ];
    let mut output = Vec::new();
    for (epsilon, delta, capacity) in configs {
        let config = Config::from_error(epsilon, delta, capacity, seed)?;
        let mut sketch = Sketch::new(config)?;
        let mut exact = HashMap::<String, u64>::new();
        let mut rng = seed;
        for _ in 0..events {
            rng = rng.wrapping_add(0x9e3779b97f4a7c15);
            let mut x = rng;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
            x ^= x >> 31;
            let (item, weight) = if x % 10 < 7 {
                let rank = ((x >> 8) % 100) as usize + 1;
                (format!("zipf-{}", rank * rank / 100 + 1), 1)
            } else {
                (format!("uniform-{}", x % 1000), 1)
            };
            sketch.update(&item, weight)?;
            *exact.entry(item).or_default() += weight;
        }
        let candidates = sketch.top_k(capacity);
        let max_error = candidates
            .iter()
            .filter_map(|entry| {
                exact
                    .get(&entry.item)
                    .map(|actual| entry.estimate.abs_diff(*actual))
            })
            .max()
            .unwrap_or(0);
        let within_bound = candidates.iter().all(|entry| {
            exact.get(&entry.item).is_some_and(|actual| {
                entry.estimate >= *actual && entry.estimate - *actual <= entry.error_bound
            })
        });
        let mut left = Sketch::new(config)?;
        let mut right = Sketch::new(config)?;
        let mut exact_shards = HashMap::<String, u64>::new();
        rng = seed;
        for index in 0..events {
            rng = rng.wrapping_add(0x9e3779b97f4a7c15);
            let mut x = rng;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
            x ^= x >> 31;
            let item = if x % 10 < 7 {
                let rank = ((x >> 8) % 100) as usize + 1;
                format!("zipf-{}", rank * rank / 100 + 1)
            } else {
                format!("uniform-{}", x % 1000)
            };
            if index < events / 2 {
                left.update(&item, 1)?;
            } else {
                right.update(&item, 1)?;
            }
            *exact_shards.entry(item).or_default() += 1;
        }
        left.merge(&right)?;
        let merge_estimates_within_bound = exact_shards.iter().all(|(item, actual)| {
            let estimate = left.estimate(item);
            estimate >= *actual
                && estimate - *actual <= (config.epsilon() * events as f64).ceil() as u64
        });
        let merge_candidates = left.top_k(capacity);
        let merge_candidate_bounds_hold = merge_candidates.iter().all(|entry| {
            let actual = exact_shards.get(&entry.item).copied().unwrap_or(0);
            entry.estimate >= actual && entry.estimate - actual <= entry.error_bound
        });
        output.push(json!({"epsilon":epsilon,"delta":delta,"width":config.width,"depth":config.depth,"capacity":capacity,"counter_cells":config.width*config.depth,"events":events,"max_candidate_error":max_error,"candidates_within_error_bound":within_bound,"merge_estimates_within_bound":merge_estimates_within_bound,"merge_candidate_bounds_hold":merge_candidate_bounds_hold,"top_k":candidates}));
    }
    Ok(json!({"op":"sweep","seed":seed,"results":output}))
}
