use serde::{Deserialize, Serialize};
use std::{env, fs, process};

#[derive(Debug, Deserialize)]
struct Dataset {
    version: u32,
    samples: Vec<Sample>,
}

#[derive(Debug, Clone, Deserialize)]
struct Sample {
    id: String,
    bytes: usize,
    #[serde(default)]
    metadata: serde_json::Map<String, serde_json::Value>,
    layers: std::collections::BTreeMap<String, Feature>,
}

#[derive(Debug, Clone, Deserialize)]
struct Feature {
    min: f64,
    max: f64,
    histogram: Vec<f64>,
}

#[derive(Debug, Deserialize)]
struct Options {
    #[serde(default = "default_coverage")]
    coverage_weight: f64,
    #[serde(default = "default_diversity")]
    diversity_weight: f64,
    #[serde(default)]
    max_samples: Option<usize>,
    #[serde(default)]
    max_bytes: Option<usize>,
    #[serde(default)]
    seed: u64,
}

fn default_coverage() -> f64 {
    0.7
}
fn default_diversity() -> f64 {
    0.3
}

#[derive(Serialize)]
struct Plan {
    version: u32,
    selected: Vec<Selected>,
    total_bytes: usize,
    objective_score: f64,
    layers: Vec<LayerReport>,
}

#[derive(Serialize)]
struct Selected {
    id: String,
    bytes: usize,
    marginal_gain: f64,
    marginal_gain_per_byte: f64,
    metadata: serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize)]
struct LayerReport {
    layer: String,
    covered_range_fraction: f64,
    histogram_bin_coverage: f64,
    saturation_risk: f64,
    selected_min: f64,
    selected_max: f64,
}

fn fail(message: &str) -> ! {
    eprintln!("error: {message}");
    process::exit(2)
}

fn validate(data: &Dataset, options: &Options) {
    if data.version != 1 {
        fail("input version must be 1");
    }
    if data.samples.is_empty() {
        fail("input must contain at least one sample");
    }
    if data.samples.len() > 100_000 {
        fail("input exceeds the 100000 sample limit");
    }
    if !options.coverage_weight.is_finite()
        || options.coverage_weight < 0.0
        || !options.diversity_weight.is_finite()
        || options.diversity_weight < 0.0
        || options.coverage_weight + options.diversity_weight <= 0.0
    {
        fail("objective weights must be finite, nonnegative, and not both zero");
    }
    if options.max_samples == Some(0) || options.max_bytes == Some(0) {
        fail("budgets must be positive");
    }
    let mut ids = std::collections::HashSet::new();
    let reference = &data.samples[0].layers;
    if reference.is_empty() {
        fail("samples must contain at least one layer");
    }
    for sample in &data.samples {
        if sample.id.is_empty() || !ids.insert(&sample.id) {
            fail("sample ids must be nonempty and unique");
        }
        if sample.bytes == 0 {
            fail("sample byte costs must be positive");
        }
        if sample.layers.len() != reference.len() || sample.layers.keys().ne(reference.keys()) {
            fail("every sample must provide the same layers");
        }
        for (name, feature) in &sample.layers {
            if !feature.min.is_finite()
                || !feature.max.is_finite()
                || feature.min > feature.max
                || feature.histogram.is_empty()
                || feature.histogram.len() > 4096
                || feature.histogram.iter().any(|v| !v.is_finite() || *v < 0.0)
                || feature.histogram.iter().sum::<f64>() <= 0.0
            {
                fail(&format!("invalid feature for layer {name}"));
            }
            if feature.histogram.len() != reference[name].histogram.len() {
                fail("histogram bin counts must match per layer");
            }
        }
    }
}

fn distance(a: &[f64], b: &[f64]) -> f64 {
    let sum_a: f64 = a.iter().sum();
    let sum_b: f64 = b.iter().sum();
    0.5 * a
        .iter()
        .zip(b)
        .map(|(x, y)| ((x / sum_a) - (y / sum_b)).abs())
        .sum::<f64>()
}

fn score(data: &Dataset, chosen: &[usize], options: &Options) -> f64 {
    let layers = &data.samples[0].layers;
    let weight_sum = options.coverage_weight + options.diversity_weight;
    let mut coverage = 0.0;
    let mut diversity = 0.0;
    for name in layers.keys() {
        let all_min = data
            .samples
            .iter()
            .map(|s| s.layers[name].min)
            .fold(f64::INFINITY, f64::min);
        let all_max = data
            .samples
            .iter()
            .map(|s| s.layers[name].max)
            .fold(f64::NEG_INFINITY, f64::max);
        let selected_min = chosen
            .iter()
            .map(|&i| data.samples[i].layers[name].min)
            .fold(f64::INFINITY, f64::min);
        let selected_max = chosen
            .iter()
            .map(|&i| data.samples[i].layers[name].max)
            .fold(f64::NEG_INFINITY, f64::max);
        let span = all_max - all_min;
        coverage += if chosen.is_empty() {
            0.0
        } else if span == 0.0 {
            1.0
        } else {
            (selected_max - selected_min) / span
        };
        if chosen.len() > 1 {
            let mut pair = 0.0;
            let mut count = 0;
            for x in 0..chosen.len() {
                for y in x + 1..chosen.len() {
                    pair += distance(
                        &data.samples[chosen[x]].layers[name].histogram,
                        &data.samples[chosen[y]].layers[name].histogram,
                    );
                    count += 1;
                }
            }
            diversity += pair / count as f64;
        }
    }
    let n = layers.len() as f64;
    (options.coverage_weight * coverage / n + options.diversity_weight * diversity / n) / weight_sum
}

fn run(data: Dataset, options: Options) -> Plan {
    validate(&data, &options);
    let mut chosen = Vec::new();
    let mut used = vec![false; data.samples.len()];
    let mut selected = Vec::new();
    let mut total_bytes = 0usize;
    let count_limit = options.max_samples.unwrap_or(usize::MAX);
    let byte_limit = options.max_bytes.unwrap_or(usize::MAX);
    while chosen.len() < count_limit {
        let previous = score(&data, &chosen, &options);
        let mut best: Option<(usize, f64, f64)> = None;
        for (index, sample) in data.samples.iter().enumerate() {
            if used[index] || sample.bytes > byte_limit.saturating_sub(total_bytes) {
                continue;
            }
            let mut trial = chosen.clone();
            trial.push(index);
            let gain = score(&data, &trial, &options) - previous;
            let ratio = gain / sample.bytes as f64;
            let tie = (index as u64)
                .wrapping_mul(0x9e3779b97f4a7c15)
                .wrapping_add(options.seed);
            let is_better = match best {
                None => true,
                Some((best_index, _, best_ratio)) => {
                    ratio > best_ratio + 1e-12
                        || ((ratio - best_ratio).abs() <= 1e-12
                            && tie
                                < (best_index as u64)
                                    .wrapping_mul(0x9e3779b97f4a7c15)
                                    .wrapping_add(options.seed))
                }
            };
            if is_better {
                best = Some((index, gain, ratio));
            }
        }
        let Some((index, gain, ratio)) = best else {
            break;
        };
        used[index] = true;
        total_bytes += data.samples[index].bytes;
        chosen.push(index);
        let sample = &data.samples[index];
        selected.push(Selected {
            id: sample.id.clone(),
            bytes: sample.bytes,
            marginal_gain: gain,
            marginal_gain_per_byte: ratio,
            metadata: sample.metadata.clone(),
        });
    }
    let mut reports = Vec::new();
    for name in data.samples[0].layers.keys() {
        let min = chosen
            .iter()
            .map(|&i| data.samples[i].layers[name].min)
            .fold(f64::INFINITY, f64::min);
        let max = chosen
            .iter()
            .map(|&i| data.samples[i].layers[name].max)
            .fold(f64::NEG_INFINITY, f64::max);
        let all_min = data
            .samples
            .iter()
            .map(|s| s.layers[name].min)
            .fold(f64::INFINITY, f64::min);
        let all_max = data
            .samples
            .iter()
            .map(|s| s.layers[name].max)
            .fold(f64::NEG_INFINITY, f64::max);
        let span = all_max - all_min;
        let covered = if chosen.is_empty() {
            0.0
        } else if span == 0.0 {
            1.0
        } else {
            (max - min) / span
        };
        let bins = data.samples[0].layers[name].histogram.len();
        let mut seen = vec![false; bins];
        for &index in &chosen {
            for (bin, count) in data.samples[index].layers[name]
                .histogram
                .iter()
                .enumerate()
            {
                seen[bin] |= *count > 0.0;
            }
        }
        let bin_coverage = if chosen.is_empty() {
            0.0
        } else {
            seen.iter().filter(|&&v| v).count() as f64 / bins as f64
        };
        reports.push(LayerReport {
            layer: name.clone(),
            covered_range_fraction: covered,
            histogram_bin_coverage: bin_coverage,
            saturation_risk: 1.0 - covered,
            selected_min: if chosen.is_empty() { 0.0 } else { min },
            selected_max: if chosen.is_empty() { 0.0 } else { max },
        });
    }
    Plan {
        version: 1,
        selected,
        total_bytes,
        objective_score: score(&data, &chosen, &options),
        layers: reports,
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 || args[1] != "plan" {
        fail("usage: quant-calibration-planner plan INPUT.json OPTIONS.json");
    }
    let read_bounded = |path: &str| {
        let bytes = fs::read(path).unwrap_or_else(|e| fail(&format!("cannot read {path}: {e}")));
        if bytes.len() > 64 * 1024 * 1024 {
            fail("input files are limited to 64 MiB");
        }
        bytes
    };
    let data: Dataset = serde_json::from_slice(&read_bounded(&args[2]))
        .unwrap_or_else(|e| fail(&format!("invalid input JSON: {e}")));
    let options: Options = serde_json::from_slice(&read_bounded(&args[3]))
        .unwrap_or_else(|e| fail(&format!("invalid options JSON: {e}")));
    println!(
        "{}",
        serde_json::to_string_pretty(&run(data, options))
            .unwrap_or_else(|e| fail(&format!("cannot serialize plan: {e}")))
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Dataset, Options) {
        let data = serde_json::from_str(
            r#"{"version":1,"samples":[
          {"id":"center","bytes":2,"layers":{"block":{"min":0,"max":1,"histogram":[8,2]}}},
          {"id":"low","bytes":2,"layers":{"block":{"min":-1,"max":0.2,"histogram":[10,0]}}},
          {"id":"high","bytes":2,"layers":{"block":{"min":0.8,"max":2,"histogram":[0,10]}}}] }"#,
        )
        .unwrap();
        let options = serde_json::from_str(
            r#"{"coverage_weight":1,"diversity_weight":0,"max_samples":2,"max_bytes":4,"seed":11}"#,
        )
        .unwrap();
        (data, options)
    }
    #[test]
    fn respects_budget_and_covers_candidate_extremes() {
        let (data, options) = fixture();
        let plan = run(data, options);
        assert_eq!(plan.total_bytes, 4);
        assert_eq!(plan.selected.len(), 2);
        assert!((plan.layers[0].covered_range_fraction - 1.0).abs() < 1e-12);
    }
    #[test]
    fn seeded_selection_is_deterministic() {
        let (data, options) = fixture();
        let first = serde_json::to_string(&run(data, options)).unwrap();
        let (data, options) = fixture();
        assert_eq!(first, serde_json::to_string(&run(data, options)).unwrap());
    }
}
