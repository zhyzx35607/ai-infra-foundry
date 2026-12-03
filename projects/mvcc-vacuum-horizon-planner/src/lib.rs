use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type TxId = u64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Input {
    pub oldest_unassigned: TxId,
    #[serde(default)]
    pub active_snapshots: Vec<Snapshot>,
    #[serde(default)]
    pub replication_consumers: Vec<Consumer>,
    #[serde(default)]
    pub prepared_transactions: Vec<Prepared>,
    pub policy: Policy,
    #[serde(default)]
    pub tables: Vec<Table>,
    #[serde(default)]
    pub growth: Vec<GrowthScenario>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    pub visible: TxRange,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Consumer {
    pub id: String,
    pub acknowledged_through: TxId,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prepared {
    pub id: String,
    pub xid: TxId,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub retain_from: TxId,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TxRange {
    pub start: TxId,
    pub end: TxId,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub name: String,
    pub groups: Vec<KeyGroup>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyGroup {
    pub key: String,
    pub versions: Vec<Version>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub xid: TxId,
    pub bytes: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrowthScenario {
    pub name: String,
    pub bytes_per_tx: u64,
    pub transactions_per_second: u64,
    pub seconds: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub effective_cutoff: TxId,
    pub constraints: Vec<Constraint>,
    pub limiting_constraints: Vec<String>,
    pub retained: Retention,
    pub growth: Vec<GrowthEstimate>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Constraint {
    pub kind: String,
    pub id: String,
    pub cutoff: TxId,
}
#[derive(Debug, Clone, Serialize)]
pub struct Retention {
    pub tables: Vec<TableRetention>,
    pub total_bytes: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct TableRetention {
    pub table: String,
    pub key_groups: Vec<GroupRetention>,
    pub total_bytes: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct GroupRetention {
    pub key: String,
    pub retained_versions: usize,
    pub retained_bytes: u64,
    pub reclaimable_bytes: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct GrowthEstimate {
    pub name: String,
    pub added_bytes: u64,
    pub projected_backlog_bytes: u64,
}

impl Input {
    pub fn validate(&self) -> Result<(), String> {
        if self.oldest_unassigned == 0 {
            return Err("oldest_unassigned must be positive".into());
        }
        if self.policy.retain_from == 0 || self.policy.retain_from > self.oldest_unassigned {
            return Err(
                "policy retain_from must be positive and not exceed oldest_unassigned".into(),
            );
        }
        let mut snapshot_ids = std::collections::BTreeSet::new();
        for snapshot in &self.active_snapshots {
            if snapshot.id.is_empty()
                || !snapshot_ids.insert(&snapshot.id)
                || snapshot.visible.start == 0
                || snapshot.visible.start >= snapshot.visible.end
                || snapshot.visible.end > self.oldest_unassigned
            {
                return Err(format!(
                    "invalid transaction range for snapshot {}",
                    snapshot.id
                ));
            }
        }
        let mut consumer_ids = std::collections::BTreeSet::new();
        for consumer in &self.replication_consumers {
            if consumer.id.is_empty()
                || !consumer_ids.insert(&consumer.id)
                || consumer.acknowledged_through >= self.oldest_unassigned
            {
                return Err(format!(
                    "invalid acknowledgement for consumer {}",
                    consumer.id
                ));
            }
        }
        let mut prepared_ids = std::collections::BTreeSet::new();
        let mut prepared_xids = std::collections::BTreeSet::new();
        for p in &self.prepared_transactions {
            if p.id.is_empty()
                || !prepared_ids.insert(&p.id)
                || !prepared_xids.insert(p.xid)
                || p.xid == 0
                || p.xid >= self.oldest_unassigned
            {
                return Err(format!("invalid prepared transaction {}", p.id));
            }
        }
        let mut table_names = std::collections::BTreeSet::new();
        for table in &self.tables {
            if table.name.is_empty() || !table_names.insert(&table.name) {
                return Err("table names must be nonempty and unique".into());
            }
            let mut keys = std::collections::BTreeSet::new();
            for group in &table.groups {
                if group.key.is_empty() || !keys.insert(&group.key) {
                    return Err("key-group names must be nonempty and unique per table".into());
                }
                let mut seen = std::collections::BTreeSet::new();
                for v in &group.versions {
                    if v.xid == 0 || v.xid >= self.oldest_unassigned || !seen.insert(v.xid) {
                        return Err(format!(
                            "invalid or duplicate version xid in {}:{}",
                            table.name, group.key
                        ));
                    }
                }
            }
        }
        let mut scenario_names = std::collections::BTreeSet::new();
        for scenario in &self.growth {
            if scenario.name.is_empty() || !scenario_names.insert(&scenario.name) {
                return Err("growth scenario names must be nonempty and unique".into());
            }
        }
        Ok(())
    }

    pub fn plan(&self) -> Result<Report, String> {
        self.validate()?;
        let mut constraints = vec![Constraint {
            kind: "policy".into(),
            id: "retention_floor".into(),
            cutoff: self.policy.retain_from,
        }];
        for s in &self.active_snapshots {
            constraints.push(Constraint {
                kind: "snapshot".into(),
                id: s.id.clone(),
                cutoff: s.visible.start,
            });
        }
        for c in &self.replication_consumers {
            constraints.push(Constraint {
                kind: "replication_consumer".into(),
                id: c.id.clone(),
                cutoff: c
                    .acknowledged_through
                    .checked_add(1)
                    .ok_or("transaction cutoff overflow")?,
            });
        }
        for p in &self.prepared_transactions {
            constraints.push(Constraint {
                kind: "prepared_transaction".into(),
                id: p.id.clone(),
                cutoff: p.xid,
            });
        }
        constraints.push(Constraint {
            kind: "transaction_frontier".into(),
            id: "oldest_unassigned".into(),
            cutoff: self.oldest_unassigned,
        });
        constraints.sort_by(|a, b| (&a.kind, &a.id).cmp(&(&b.kind, &b.id)));
        let cutoff = constraints
            .iter()
            .map(|c| c.cutoff)
            .min()
            .unwrap_or(self.oldest_unassigned)
            .min(self.oldest_unassigned);
        let limiting_constraints = constraints
            .iter()
            .filter(|c| c.cutoff == cutoff)
            .map(|c| format!("{}:{}", c.kind, c.id))
            .collect();
        let mut tables = Vec::new();
        let mut total_bytes = 0u64;
        for table in &self.tables {
            let mut groups = Vec::new();
            let mut table_bytes = 0u64;
            for group in &table.groups {
                let anchor = group
                    .versions
                    .iter()
                    .filter(|v| v.xid < cutoff)
                    .max_by_key(|v| v.xid)
                    .map(|v| v.xid);
                let mut retained_bytes = 0u64;
                let mut reclaimable_bytes = 0u64;
                let mut retained_versions = 0usize;
                for version in &group.versions {
                    if version.xid >= cutoff || Some(version.xid) == anchor {
                        retained_bytes = retained_bytes
                            .checked_add(version.bytes)
                            .ok_or("retained byte total overflow")?;
                        retained_versions = retained_versions
                            .checked_add(1)
                            .ok_or("retained version count overflow")?;
                    } else {
                        reclaimable_bytes = reclaimable_bytes
                            .checked_add(version.bytes)
                            .ok_or("reclaimable byte total overflow")?;
                    }
                }
                table_bytes = table_bytes
                    .checked_add(retained_bytes)
                    .ok_or("table byte total overflow")?;
                groups.push(GroupRetention {
                    key: group.key.clone(),
                    retained_versions,
                    retained_bytes,
                    reclaimable_bytes,
                });
            }
            total_bytes = total_bytes
                .checked_add(table_bytes)
                .ok_or("total byte overflow")?;
            tables.push(TableRetention {
                table: table.name.clone(),
                key_groups: groups,
                total_bytes: table_bytes,
            });
        }
        let mut growth = Vec::new();
        for g in &self.growth {
            let added_bytes = g
                .bytes_per_tx
                .checked_mul(g.transactions_per_second)
                .and_then(|v| v.checked_mul(g.seconds))
                .ok_or_else(|| format!("growth arithmetic overflow in {}", g.name))?;
            growth.push(GrowthEstimate {
                name: g.name.clone(),
                added_bytes,
                projected_backlog_bytes: total_bytes
                    .checked_add(added_bytes)
                    .ok_or("projected backlog overflow")?,
            });
        }
        Ok(Report {
            effective_cutoff: cutoff,
            constraints,
            limiting_constraints,
            retained: Retention {
                tables,
                total_bytes,
            },
            growth,
        })
    }
}

pub fn parse_and_plan(text: &str) -> Result<Report, String> {
    let input: Input =
        serde_json::from_str(text).map_err(|e| format!("invalid input JSON: {e}"))?;
    input.plan()
}

pub fn ordered_constraint_counts(report: &Report) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for c in &report.constraints {
        *counts.entry(c.kind.clone()).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &str = include_str!("../fixtures/stale-consumer.json");

    #[test]
    fn stale_consumer_holds_horizon_and_releases_measurable_bytes() {
        let input: Input = serde_json::from_str(FIXTURE).unwrap();
        let before = input.plan().unwrap();
        assert_eq!(before.effective_cutoff, 3);
        assert_eq!(
            before.limiting_constraints,
            vec!["replication_consumer:stale"]
        );
        assert_eq!(before.retained.total_bytes, 360);
        let mut advanced = input.clone();
        advanced.replication_consumers.retain(|c| c.id != "stale");
        let after = advanced.plan().unwrap();
        assert_eq!(after.effective_cutoff, 7);
        assert_eq!(after.retained.total_bytes, 180);
        assert_eq!(
            before.retained.total_bytes - after.retained.total_bytes,
            180
        );
    }

    #[test]
    fn rejects_bad_ranges_and_checked_arithmetic_overflow() {
        let mut input: Input = serde_json::from_str(FIXTURE).unwrap();
        input.active_snapshots.push(Snapshot {
            id: "bad".into(),
            visible: TxRange { start: 9, end: 2 },
        });
        assert!(input
            .plan()
            .unwrap_err()
            .contains("invalid transaction range"));
        let mut input: Input = serde_json::from_str(FIXTURE).unwrap();
        input.prepared_transactions = vec![
            Prepared {
                id: "one".into(),
                xid: 4,
            },
            Prepared {
                id: "two".into(),
                xid: 4,
            },
        ];
        assert!(input
            .plan()
            .unwrap_err()
            .contains("invalid prepared transaction"));
        let mut input: Input = serde_json::from_str(FIXTURE).unwrap();
        input.growth.push(GrowthScenario {
            name: "overflow".into(),
            bytes_per_tx: u64::MAX,
            transactions_per_second: 2,
            seconds: 2,
        });
        assert!(input
            .plan()
            .unwrap_err()
            .contains("growth arithmetic overflow"));

        let overflowing_range = FIXTURE.replace("\"end\":9", "\"end\":18446744073709551616");
        assert!(parse_and_plan(&overflowing_range)
            .unwrap_err()
            .contains("invalid input JSON"));
    }

    #[test]
    fn reports_every_constraint_tied_at_the_horizon() {
        let mut input: Input = serde_json::from_str(FIXTURE).unwrap();
        input.policy.retain_from = 3;
        input.active_snapshots[0].visible = TxRange { start: 3, end: 4 };
        input.prepared_transactions.push(Prepared {
            id: "prepared".into(),
            xid: 3,
        });
        let report = input.plan().unwrap();
        assert_eq!(report.effective_cutoff, 3);
        assert_eq!(
            report.limiting_constraints,
            vec![
                "policy:retention_floor",
                "prepared_transaction:prepared",
                "replication_consumer:stale",
                "snapshot:dashboard",
            ]
        );
    }

    #[test]
    fn rejects_retained_byte_total_overflow() {
        let mut input: Input = serde_json::from_str(FIXTURE).unwrap();
        input.tables[0].groups.extend([
            KeyGroup {
                key: "large-a".into(),
                versions: vec![Version {
                    xid: 1,
                    bytes: u64::MAX,
                }],
            },
            KeyGroup {
                key: "large-b".into(),
                versions: vec![Version { xid: 1, bytes: 1 }],
            },
        ]);
        assert!(input
            .plan()
            .unwrap_err()
            .contains("table byte total overflow"));
    }
}
