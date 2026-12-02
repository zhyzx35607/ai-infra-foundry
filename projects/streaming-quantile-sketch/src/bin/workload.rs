use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{self, Read};
use streaming_quantile_sketch::Sketch;

#[derive(Deserialize)]
struct Workload {
    #[serde(default)]
    seed: u64,
    #[serde(default)]
    count: Option<usize>,
    #[serde(default)]
    distribution: Option<String>,
    #[serde(default = "default_capacity")]
    capacity: usize,
    #[serde(default = "default_shards")]
    shards: usize,
    #[serde(default = "default_quantiles")]
    quantiles: Vec<f64>,
}
fn default_capacity() -> usize {
    256
}
fn default_shards() -> usize {
    4
}
fn default_quantiles() -> Vec<f64> {
    vec![0.5, 0.9, 0.99]
}

// SplitMix64 provides reproducible input independent of platform RNG implementations.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        ((self.next() >> 11) as f64) / ((1u64 << 53) as f64)
    }
    fn sample(&mut self, distribution: &str) -> Result<f64, String> {
        let u = self.unit().max(f64::MIN_POSITIVE);
        match distribution {
            "uniform" => Ok(self.unit()),
            // Concentrates mass near zero while keeping a bounded [0,1] range.
            "skewed" => Ok(u * u * u),
            // Pareto-like tail with finite values and median near one.
            "heavy_tail" => Ok((1.0 / u).sqrt() - 1.0),
            other => Err(format!(
                "unknown distribution {other:?}; expected uniform, skewed, or heavy_tail"
            )),
        }
    }
}
fn exact_quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = q * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}
fn rank(sorted: &[f64], value: f64) -> usize {
    sorted.partition_point(|v| *v < value)
}
fn run(w: Workload) -> Result<Value, String> {
    if w.shards == 0 {
        return Err("shards must be greater than zero".into());
    }
    if w.capacity == 0 {
        return Err("capacity must be greater than zero".into());
    }
    if w.quantiles
        .iter()
        .any(|q| !q.is_finite() || !(0.0..=1.0).contains(q))
    {
        return Err("quantiles must be finite values in [0,1]".into());
    }
    let mut rng = Rng(w.seed);
    let count = w.count.unwrap_or(0);
    let distribution = w.distribution.as_deref();
    let mut sketches = (0..w.shards)
        .map(|_| Sketch::new(w.capacity).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut values = Vec::with_capacity(count);
    for i in 0..count {
        let x = rng.sample(distribution.ok_or("distribution is required when count is set")?)?;
        sketches[i % w.shards]
            .insert(x)
            .map_err(|e| e.to_string())?;
        values.push(x);
    }
    let mut merged = Sketch::new(w.capacity).map_err(|e| e.to_string())?;
    for shard in &sketches {
        merged.merge(shard).map_err(|e| e.to_string())?;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let results = w
        .quantiles
        .into_iter()
        .map(|q| {
            let estimate = merged.quantile(q).map_err(|e| e.to_string())?;
            let exact = if n == 0 {
                None
            } else {
                Some(exact_quantile(&values, q))
            };
            let rank_error = match (estimate, exact) {
                (Some(v), Some(_)) => {
                    Some(((rank(&values, v) as f64 - q * n as f64).abs()) / n as f64)
                }
                _ => None,
            };
            Ok(json!({"q": q, "estimated": estimate, "exact": exact, "rank_error": rank_error}))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(
        json!({"seed": w.seed, "distribution": w.distribution, "count": n,
        "shards": w.shards, "capacity": w.capacity, "quantiles": results,
        "retained_state": merged.retained_len(), "retained_state_bytes": merged.retained_state_bytes(),
        "configured_rank_error_bound": merged.rank_error_bound()}),
    )
}

fn run_values(input: &str) -> Result<Value, String> {
    let values = input
        .lines()
        .filter(|entry| !entry.trim().is_empty())
        .map(|entry| {
            serde_json::from_str::<f64>(entry)
                .map_err(|e| format!("invalid numeric JSONL value: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut sketch = Sketch::new(256)?;
    let mut exact = Vec::with_capacity(values.len());
    for value in values {
        sketch.insert(value)?;
        exact.push(value);
    }
    exact.sort_by(f64::total_cmp);
    let quantiles = [0.5, 0.9, 0.99]
        .into_iter()
        .map(|q| {
            let estimate = sketch.quantile(q)?;
            let rank_error = estimate.map(|value| {
                let rank = exact.partition_point(|sample| *sample < value);
                (rank as f64 / exact.len().max(1) as f64 - q).abs()
            });
            Ok(json!({"q": q, "estimated": estimate, "rank_error": rank_error}))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(
        json!({"count": sketch.observations(), "quantiles": quantiles,
        "retained_state": sketch.retained_len(), "retained_state_bytes": sketch.retained_state_bytes(),
        "configured_rank_error_bound": sketch.rank_error_bound()}),
    )
}
fn main() {
    let mut input = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut input) {
        println!("{}", json!({"error": error.to_string()}));
        return;
    }
    let first = input.lines().find(|line| !line.trim().is_empty());
    if first.is_some_and(|line| serde_json::from_str::<Value>(line).is_ok_and(|v| v.is_number())) {
        match run_values(&input) {
            Ok(output) => println!("{}", output),
            Err(error) => println!("{}", json!({"error": error})),
        }
        return;
    }
    for (line_no, line) in input.lines().enumerate() {
        let result = serde_json::from_str::<Workload>(line)
            .map_err(|e| e.to_string())
            .and_then(run);
        let output = result.unwrap_or_else(|error| json!({"error": error, "line": line_no + 1}));
        println!("{}", output);
    }
}
