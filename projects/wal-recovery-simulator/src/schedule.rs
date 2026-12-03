//! Crash points and a small durability model for WAL prefixes.
//!
//! Each crash point is evaluated independently. An append point has no
//! completed flush before it; a flush point means the prefix through
//! `after_record` has reached stable storage; and a commit point represents a
//! completed, acknowledged commit durability boundary through that record.

use crate::recovery::{recover, Recovery};
use crate::WalRecord;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The WAL event that completed immediately before a simulated crash.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Boundary {
    /// A record was appended, but no flush completed at this point.
    Append,
    /// A successful fsync completed for the record prefix.
    Flush,
    /// The protocol's commit durability boundary completed.
    Commit,
}

/// A crash after `after_record` records at the indicated boundary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrashPoint {
    pub boundary: Boundary,
    pub after_record: usize,
}

/// Interval-based placement for independently simulated write and fsync
/// crash points. A zero interval disables that class of boundary.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduleConfig {
    pub write_interval: usize,
    pub fsync_interval: usize,
}

/// Enumerate append and fsync crash points, plus the final completed commit.
///
/// Points are evaluated independently: append points assume no preceding
/// flush, while flush points assume the entire prefix through their record
/// count was successfully flushed.
pub fn crash_schedule(
    record_count: usize,
    write_boundaries: bool,
    fsync_boundaries: bool,
) -> Vec<CrashPoint> {
    crash_schedule_with_config(
        record_count,
        ScheduleConfig {
            write_interval: usize::from(write_boundaries),
            fsync_interval: usize::from(fsync_boundaries),
        },
    )
}

/// Generate crash points every configured number of records. For example,
/// an interval of 3 emits points after records 3, 6, 9, and so on. The final
/// commit point is always emitted, even when neither interval divides the log.
pub fn crash_schedule_with_config(record_count: usize, config: ScheduleConfig) -> Vec<CrashPoint> {
    let mut schedule = Vec::new();
    if config.write_interval > 0 {
        schedule.extend(
            (config.write_interval..=record_count)
                .step_by(config.write_interval)
                .map(|after_record| CrashPoint {
                    boundary: Boundary::Append,
                    after_record,
                }),
        );
    }
    if config.fsync_interval > 0 {
        schedule.extend(
            (config.fsync_interval..=record_count)
                .step_by(config.fsync_interval)
                .map(|after_record| CrashPoint {
                    boundary: Boundary::Flush,
                    after_record,
                }),
        );
    }
    schedule.push(CrashPoint {
        boundary: Boundary::Commit,
        after_record: record_count,
    });
    schedule
}

/// Recover from the durable prefix visible at a crash point.
///
/// With `require_fsync`, newly appended data survives only after its flush
/// boundary completes. Without it, appended records are assumed immediately
/// durable. A commit point is defined as the protocol having completed the
/// required durability step before acknowledging commit through `after_record`.
pub fn simulate(records: &[WalRecord], crash: &CrashPoint, require_fsync: bool) -> Recovery {
    let written = crash.after_record.min(records.len());
    let durable = match crash.boundary {
        Boundary::Append if require_fsync => 0,
        Boundary::Append | Boundary::Flush | Boundary::Commit => written,
    };
    let mut recovery = recover(&records[..durable]);
    let acknowledged: BTreeSet<_> = records[..durable]
        .iter()
        .filter(|record| matches!(&record.kind, crate::RecordKind::Commit))
        .map(|record| record.transaction_id)
        .collect();
    let recovered: BTreeSet<_> = recovery.committed_transactions.iter().copied().collect();
    recovery.durability_violations.extend(
        acknowledged
            .difference(&recovered)
            .map(|transaction_id| {
                format!(
                    "transaction {transaction_id} had a commit marker in the durable prefix but was not recovered"
                )
            }),
    );
    recovery
}

#[cfg(test)]
mod tests {
    use super::{
        crash_schedule, crash_schedule_with_config, simulate, Boundary, CrashPoint, ScheduleConfig,
    };
    use crate::{RecordKind, WalRecord};

    fn committed_log() -> Vec<WalRecord> {
        vec![
            WalRecord::new(
                41,
                1,
                RecordKind::Put {
                    key: "color".into(),
                    value: "blue".into(),
                },
            ),
            WalRecord::new(41, 2, RecordKind::Commit),
        ]
    }

    #[test]
    fn commit_survives_only_after_its_durability_boundary() {
        let records = committed_log();
        let append = CrashPoint {
            boundary: Boundary::Append,
            after_record: 2,
        };
        assert!(simulate(&records, &append, true)
            .committed_transactions
            .is_empty());
        assert!(simulate(&records, &append, true)
            .durability_violations
            .is_empty());
        assert_eq!(simulate(&records, &append, false).state["color"], "blue");

        let flush_before_commit = CrashPoint {
            boundary: Boundary::Flush,
            after_record: 1,
        };
        assert!(simulate(&records, &flush_before_commit, true)
            .committed_transactions
            .is_empty());
        let flush_through_commit = CrashPoint {
            boundary: Boundary::Flush,
            after_record: 2,
        };
        assert_eq!(
            simulate(&records, &flush_through_commit, true).state["color"],
            "blue"
        );
    }

    #[test]
    fn acknowledged_commit_lost_to_corruption_is_a_durability_violation() {
        let mut records = committed_log();
        records[0].checksum ^= 1;
        let flush = CrashPoint {
            boundary: Boundary::Flush,
            after_record: 2,
        };

        let recovery = simulate(&records, &flush, true);
        assert!(recovery.state.is_empty());
        assert_eq!(recovery.durability_violations.len(), 1);
        assert!(recovery.durability_violations[0].contains("transaction 41"));
    }

    #[test]
    fn schedule_covers_requested_append_and_flush_boundaries() {
        let schedule = crash_schedule(2, true, true);
        assert_eq!(schedule.len(), 5);
        assert_eq!(schedule[0].boundary, Boundary::Append);
        assert_eq!(schedule[2].boundary, Boundary::Flush);
        assert_eq!(schedule[4].boundary, Boundary::Commit);
    }

    #[test]
    fn schedule_supports_independent_write_and_fsync_intervals() {
        let schedule = crash_schedule_with_config(
            5,
            ScheduleConfig {
                write_interval: 2,
                fsync_interval: 3,
            },
        );
        assert_eq!(
            schedule,
            vec![
                CrashPoint {
                    boundary: Boundary::Append,
                    after_record: 2,
                },
                CrashPoint {
                    boundary: Boundary::Append,
                    after_record: 4,
                },
                CrashPoint {
                    boundary: Boundary::Flush,
                    after_record: 3,
                },
                CrashPoint {
                    boundary: Boundary::Commit,
                    after_record: 5,
                },
            ]
        );
    }
}
