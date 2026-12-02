use lsm_compaction_simulator::sweep::{run, SweepConfig};
use lsm_compaction_simulator::workload::{generate, GeneratorConfig, Scenario};
use lsm_compaction_simulator::{
    Config, Operation, Policy, Simulator, WorkloadRecord, FORMAT_VERSION,
};

#[test]
fn seeded_sweep_is_deterministic_and_compaction_bounds_run_count() {
    let sweep = SweepConfig {
        version: FORMAT_VERSION,
        seed: 325,
        records: 40,
        bytes_per_ingest: 256,
        size_ratios: vec![4.0],
        throughputs: vec![4_096],
    };
    let first = run(&sweep).unwrap();
    let second = run(&sweep).unwrap();
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
    assert_eq!(first.len(), 6);

    let config = Config {
        policy: Policy::Leveled,
        base_level_bytes: 256,
        levels: 3,
        compaction_bytes_per_tick: 4_096,
        size_ratio: 2.0,
        ..Config::default()
    };
    let mut simulator = Simulator::new(config).unwrap();
    for tick in 1..=200 {
        simulator
            .apply(&WorkloadRecord {
                version: FORMAT_VERSION,
                tick,
                operation: Operation::Ingest {
                    bytes: 64,
                    tombstone_bytes: 0,
                    min_key: 7,
                    max_key: 7,
                },
            })
            .unwrap();
    }
    let report = simulator.report();
    assert!(report.run_count <= 8, "run count was {}", report.run_count);
    assert_eq!(
        report.physical_bytes,
        simulator.runs.iter().map(|run| run.bytes).sum::<u64>()
    );
    assert_eq!(report.ingested_bytes, 200 * 64);
    assert!(report.written_bytes >= report.ingested_bytes);
    assert!(report.pending_bytes <= report.physical_bytes);
    assert_eq!(
        report.write_amplification,
        report.written_bytes as f64 / report.ingested_bytes as f64
    );
}

#[test]
fn fixed_seed_generator_covers_deletion_workload_and_repeats() {
    let config = GeneratorConfig {
        version: FORMAT_VERSION,
        seed: 99,
        scenario: Scenario::DeletionHeavy,
        records: 30,
        bytes_per_ingest: 1_024,
        query_every: 3,
    };
    let first = generate(&config).unwrap();
    assert_eq!(first, generate(&config).unwrap());
    assert!(first.iter().any(|record| matches!(record.operation, Operation::Ingest { tombstone_bytes, .. } if tombstone_bytes > 0)));
    assert!(first
        .iter()
        .any(|record| matches!(record.operation, Operation::Query { .. })));
}

#[test]
fn low_bandwidth_compaction_retains_progress_and_reports_stalls() {
    let config = Config {
        policy: Policy::Leveled,
        base_level_bytes: 128,
        levels: 3,
        compaction_bytes_per_tick: 16,
        max_pending_bytes: 32,
        size_ratio: 2.0,
        ..Config::default()
    };
    let mut simulator = Simulator::new(config).unwrap();
    for tick in 1..=3 {
        simulator
            .apply(&WorkloadRecord {
                version: FORMAT_VERSION,
                tick,
                operation: Operation::Ingest {
                    bytes: 64,
                    tombstone_bytes: 0,
                    min_key: 0,
                    max_key: 0,
                },
            })
            .unwrap();
    }
    let report = simulator.report();
    assert_eq!(report.pending_bytes, 64);
    assert_eq!(report.compaction_read_bytes, 16);
    assert!(report.stall_ticks > 0);
}
