use crate::data::{Batch, Column, DictionaryColumn, Float64Column, Int64Column};
use crate::groupby::{
    execute, scalar_reference, AggregateSpec, GroupByOptions, GroupByResult, GroupByStrategy,
};
use std::time::{Duration, Instant};

const MAX_ROWS: usize = 1_000_000;

#[derive(Debug, Clone, Copy)]
pub struct BenchConfig {
    pub rows: usize,
    pub seed: u64,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            rows: 25_000,
            seed: 0x05ee_dc01,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Fixture {
    NullHeavy,
    Skewed,
    HighCardinality,
}

impl Fixture {
    const ALL: [Self; 3] = [Self::NullHeavy, Self::Skewed, Self::HighCardinality];

    fn name(self) -> &'static str {
        match self {
            Self::NullHeavy => "null-heavy",
            Self::Skewed => "skewed",
            Self::HighCardinality => "high-cardinality",
        }
    }

    fn seed_offset(self) -> u64 {
        match self {
            Self::NullHeavy => 0x09e3_77b9,
            Self::Skewed => 0x2b99_2ddf,
            Self::HighCardinality => 0x81a2_40b7,
        }
    }
}

#[derive(Clone, Copy)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

fn build_batch(fixture: Fixture, rows: usize, seed: u64) -> Result<Batch, String> {
    let mut rng = Rng::new(seed ^ fixture.seed_offset());
    let mut keys = Vec::with_capacity(rows);
    let mut amounts = Vec::with_capacity(rows);
    let mut measures = Vec::with_capacity(rows);
    let mut tags = Vec::with_capacity(rows);

    for row in 0..rows {
        let key_roll = rng.below(100);
        let key = match fixture {
            Fixture::NullHeavy if key_roll < 68 => None,
            Fixture::NullHeavy => Some(rng.below(32) as usize),
            Fixture::Skewed if key_roll < 82 => Some(rng.below(4) as usize),
            Fixture::Skewed => Some(4 + rng.below(252) as usize),
            Fixture::HighCardinality if key_roll < 3 => None,
            Fixture::HighCardinality => Some(row),
        };
        keys.push(key.map(|value| format!("key-{value:08}")));

        let amount_roll = rng.below(100);
        let amount_is_valid = match fixture {
            Fixture::NullHeavy => amount_roll >= 62,
            Fixture::Skewed => amount_roll >= 14,
            Fixture::HighCardinality => amount_roll >= 5,
        };
        let amount = (rng.below(4_001) as i64) - 2_000;
        amounts.push(amount_is_valid.then_some(amount));

        let measure_roll = rng.below(100);
        let measure_is_valid = match fixture {
            Fixture::NullHeavy => measure_roll >= 57,
            Fixture::Skewed => measure_roll >= 19,
            Fixture::HighCardinality => measure_roll >= 7,
        };
        // Quarter increments are exactly representable, so all execution paths
        // can be compared without tolerating accumulation-order noise.
        measures.push(measure_is_valid.then_some(amount as f64 / 4.0));

        let tag_roll = rng.below(100);
        let tag_is_valid = match fixture {
            Fixture::NullHeavy => tag_roll >= 41,
            Fixture::Skewed => tag_roll >= 9,
            Fixture::HighCardinality => tag_roll >= 4,
        };
        let tag = rng.below(128) as usize;
        tags.push(tag_is_valid.then(|| format!("tag-{tag:03}")));
    }

    let key_column =
        DictionaryColumn::from_optional_strings(keys).map_err(|error| error.to_string())?;
    let tag_column =
        DictionaryColumn::from_optional_strings(tags).map_err(|error| error.to_string())?;
    Batch::new(vec![
        Column::Utf8(key_column),
        Column::Int64(Int64Column::from_optional(amounts)),
        Column::Float64(Float64Column::from_optional(measures)),
        Column::Utf8(tag_column),
    ])
    .map_err(|error| error.to_string())
}

fn specifications() -> Vec<AggregateSpec> {
    vec![
        AggregateSpec::count_rows(),
        AggregateSpec::count(1),
        AggregateSpec::sum(1),
        AggregateSpec::sum(2),
        AggregateSpec::min(1),
        AggregateSpec::max(1),
        AggregateSpec::mean(2),
        AggregateSpec::distinct_count(3),
    ]
}

fn same_aggregates(left: &GroupByResult, right: &GroupByResult) -> bool {
    left.groups == right.groups
        && left.aggregates == right.aggregates
        && left.serialized_keys == right.serialized_keys
        && left.stats.input_rows == right.stats.input_rows
        && left.stats.groups == right.stats.groups
        && left.stats.distinct_values == right.stats.distinct_values
}

fn elapsed_seconds(duration: Duration) -> f64 {
    duration.as_secs_f64().max(f64::MIN_POSITIVE)
}

fn run_fixture(fixture: Fixture, config: BenchConfig) -> Result<(), String> {
    let batch = build_batch(fixture, config.rows, config.seed)?;
    let keys = [0];
    let aggregates = specifications();

    let reference_start = Instant::now();
    let reference = scalar_reference(&batch, &keys, &aggregates, GroupByOptions::default())
        .map_err(|error| format!("{} reference: {error}", fixture.name()))?;
    let reference_elapsed = reference_start.elapsed();

    println!(
        "fixture={} rows={} groups={} seed={} reference_ms={:.3} reference_rows_per_sec={:.0}",
        fixture.name(),
        config.rows,
        reference.stats.groups,
        config.seed,
        reference_elapsed.as_secs_f64() * 1_000.0,
        config.rows as f64 / elapsed_seconds(reference_elapsed),
    );

    for strategy in [GroupByStrategy::Hash, GroupByStrategy::Sort] {
        let start = Instant::now();
        let result = execute(
            &batch,
            &keys,
            &aggregates,
            GroupByOptions {
                strategy,
                max_rows: Some(config.rows),
                max_groups: Some(config.rows),
                max_distinct_values: Some(config.rows),
            },
        )
        .map_err(|error| format!("{} {strategy:?}: {error}", fixture.name()))?;
        let elapsed = start.elapsed();
        if !same_aggregates(&result, &reference) {
            return Err(format!(
                "{} {strategy:?} result differs from scalar reference",
                fixture.name()
            ));
        }

        println!(
            "  strategy={strategy:?} elapsed_ms={:.3} rows_per_sec={:.0} groups={} collisions={} distinct_values={}",
            elapsed.as_secs_f64() * 1_000.0,
            config.rows as f64 / elapsed_seconds(elapsed),
            result.stats.groups,
            result.stats.collisions,
            result.stats.distinct_values,
        );
    }
    Ok(())
}

pub fn run(config: BenchConfig) -> Result<(), String> {
    if config.rows == 0 {
        return Err("row count must be greater than zero".into());
    }
    if config.rows > MAX_ROWS {
        return Err(format!(
            "row count exceeds the benchmark limit of {MAX_ROWS}"
        ));
    }

    println!(
        "columnar group-by benchmark: rows={} seed={}",
        config.rows, config.seed
    );
    for fixture in Fixture::ALL {
        run_fixture(fixture, config)?;
    }
    Ok(())
}
