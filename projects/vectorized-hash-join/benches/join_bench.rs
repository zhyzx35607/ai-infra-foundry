use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use std::time::Duration;
use vectorized_hash_join::{hash_join, Column, ColumnData, JoinOptions};

const LEFT_ROWS: usize = 4096;
const RIGHT_ROWS: usize = 4096;

#[derive(Clone, Copy)]
enum KeyType {
    Int64,
    Bytes,
}

impl KeyType {
    fn label(self) -> &'static str {
        match self {
            Self::Int64 => "i64",
            Self::Bytes => "bytes",
        }
    }

    fn column(self, name: &str, rows: usize, cardinality: usize, offset: usize) -> Column {
        match self {
            Self::Int64 => Column::all_valid(
                name,
                ColumnData::I64(
                    (0..rows)
                        .map(|row| ((row * 7 + offset) % cardinality) as i64)
                        .collect(),
                ),
            ),
            Self::Bytes => Column::all_valid(
                name,
                ColumnData::Bytes(
                    (0..rows)
                        .map(|row| {
                            format!("key-{:08x}", (row * 7 + offset) % cardinality).into_bytes()
                        })
                        .collect(),
                ),
            ),
        }
    }
}

fn join_benchmarks(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vectorized-hash-join/probe");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(300));

    for key_type in [KeyType::Int64, KeyType::Bytes] {
        for duplicate_percent in [0usize, 50, 90] {
            let cardinality = (LEFT_ROWS * (100 - duplicate_percent) / 100).max(1);
            let left = key_type.column("left_key", LEFT_ROWS, cardinality, 0);
            let right = key_type.column("right_key", RIGHT_ROWS, cardinality, 3);

            for batch_width in [1usize, 64, 512] {
                group.throughput(Throughput::Elements(LEFT_ROWS as u64));
                group.bench_with_input(
                    BenchmarkId::new(
                        format!("{}-duplicate-{duplicate_percent}pct", key_type.label()),
                        batch_width,
                    ),
                    &batch_width,
                    |bencher, &width| {
                        bencher.iter(|| {
                            black_box(
                                hash_join(
                                    black_box(&left),
                                    black_box(&right),
                                    JoinOptions {
                                        probe_batch_width: width,
                                        ..JoinOptions::default()
                                    },
                                )
                                .unwrap(),
                            )
                        });
                    },
                );
            }
        }
    }

    group.finish();
}

criterion_group!(benches, join_benchmarks);
criterion_main!(benches);
