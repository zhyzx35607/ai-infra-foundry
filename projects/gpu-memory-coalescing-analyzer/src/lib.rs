use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub device: Device,
    pub warp: Warp,
    pub transaction_bytes: u64,
    pub patterns: Vec<Pattern>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: String,
    pub address_bits: u8,
    pub max_transaction_bytes: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Warp {
    pub lanes: u32,
    pub access_bytes: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Pattern {
    Contiguous {
        id: String,
        base: u64,
        elements_per_lane: u64,
    },
    Strided {
        id: String,
        base: u64,
        stride_bytes: u64,
    },
    Gather {
        id: String,
        addresses: Vec<u64>,
    },
    PerLane {
        id: String,
        addresses: Vec<Vec<u64>>,
    },
}

impl Pattern {
    pub fn id(&self) -> &str {
        match self {
            Self::Contiguous { id, .. }
            | Self::Strided { id, .. }
            | Self::Gather { id, .. }
            | Self::PerLane { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WarpMetrics {
    pub warp_index: u64,
    pub transactions: u64,
    pub useful_bytes: u64,
    pub transferred_bytes: u64,
    pub utilization: f64,
    pub divergent_lanes: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PatternMetrics {
    pub id: String,
    pub transactions: u64,
    pub useful_bytes: u64,
    pub transferred_bytes: u64,
    pub utilization: f64,
    pub wasted_bytes: u64,
    pub warps: Vec<WarpMetrics>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Analysis {
    pub schema_version: u32,
    pub device_id: String,
    pub warp_lanes: u32,
    pub transaction_bytes: u64,
    pub assumptions: Vec<String>,
    pub patterns: Vec<PatternMetrics>,
}

impl Workload {
    pub fn analyze(&self) -> Result<Analysis, String> {
        if self.schema_version != 1 {
            return Err(format!(
                "unsupported schema_version {}",
                self.schema_version
            ));
        }
        if self.device.id.is_empty() {
            return Err("device ID must not be empty".into());
        }
        if self.device.address_bits == 0 || self.device.address_bits > 64 {
            return Err("device address_bits must be in 1..=64".into());
        }
        if self.device.max_transaction_bytes == 0
            || !self.device.max_transaction_bytes.is_power_of_two()
        {
            return Err("max_transaction_bytes must be a positive power of two".into());
        }
        if self.warp.lanes == 0 || self.warp.lanes > 1024 {
            return Err("warp lanes must be in 1..=1024".into());
        }
        if self.warp.access_bytes == 0 {
            return Err("access_bytes must be positive".into());
        }
        if self.transaction_bytes == 0
            || !self.transaction_bytes.is_power_of_two()
            || self.transaction_bytes > self.device.max_transaction_bytes
        {
            return Err("transaction_bytes must be a power of two within device maximum".into());
        }
        if self.patterns.is_empty() {
            return Err("at least one access pattern is required".into());
        }
        let mut ids = BTreeSet::new();
        let mut patterns = Vec::new();
        for pattern in &self.patterns {
            if pattern.id().is_empty() || !ids.insert(pattern.id()) {
                return Err("pattern IDs must be nonempty and unique".into());
            }
            patterns.push(self.analyze_pattern(pattern)?);
        }
        Ok(Analysis { schema_version: 1, device_id: self.device.id.clone(), warp_lanes: self.warp.lanes, transaction_bytes: self.transaction_bytes,
            assumptions: vec!["Transactions are aligned fixed-size segments and accesses are charged per segment touched".into(), "Duplicate lane addresses count as useful bytes for each lane but share transferred transactions".into()], patterns })
    }

    fn analyze_pattern(&self, pattern: &Pattern) -> Result<PatternMetrics, String> {
        let lanes = self.warp.lanes as usize;
        let accesses: Vec<Vec<u64>> = match pattern {
            Pattern::Contiguous {
                base,
                elements_per_lane,
                ..
            } => {
                if *elements_per_lane == 0 {
                    return Err(format!(
                        "pattern {} elements_per_lane must be positive",
                        pattern.id()
                    ));
                }
                (0..lanes)
                    .map(|lane| {
                        (0..*elements_per_lane)
                            .map(|element| {
                                (*base)
                                    .checked_add(
                                        (lane as u64)
                                            .checked_mul(*elements_per_lane)
                                            .and_then(|v| v.checked_add(element))
                                            .and_then(|v| v.checked_mul(self.warp.access_bytes))
                                            .ok_or_else(|| {
                                                format!("pattern {} address overflow", pattern.id())
                                            })?,
                                    )
                                    .ok_or_else(|| {
                                        format!("pattern {} address overflow", pattern.id())
                                    })
                            })
                            .collect()
                    })
                    .collect::<Result<_, _>>()?
            }
            Pattern::Strided {
                base, stride_bytes, ..
            } => (0..lanes)
                .map(|lane| {
                    base.checked_add(
                        (lane as u64)
                            .checked_mul(*stride_bytes)
                            .ok_or_else(|| format!("pattern {} address overflow", pattern.id()))?,
                    )
                    .map(|address| vec![address])
                    .ok_or_else(|| format!("pattern {} address overflow", pattern.id()))
                })
                .collect::<Result<_, _>>()?,
            Pattern::Gather { addresses, .. } => {
                if addresses.len() != lanes {
                    return Err(format!(
                        "pattern {} requires one gather address per lane",
                        pattern.id()
                    ));
                }
                addresses.iter().map(|address| vec![*address]).collect()
            }
            Pattern::PerLane { addresses, .. } => {
                if addresses.len() != lanes {
                    return Err(format!(
                        "pattern {} requires one address list per lane",
                        pattern.id()
                    ));
                }
                addresses.clone()
            }
        };
        let max_address = if self.device.address_bits == 64 {
            u64::MAX
        } else {
            (1u64 << self.device.address_bits) - 1
        };
        let mut warp_metrics = Vec::new();
        for (warp_index, chunk) in accesses.chunks(lanes).enumerate() {
            let mut segments = BTreeSet::new();
            let mut useful = 0u64;
            let mut active_lanes = 0u32;
            for lane in chunk {
                if !lane.is_empty() {
                    active_lanes += 1;
                }
                for address in lane {
                    let last = address
                        .checked_add(self.warp.access_bytes - 1)
                        .ok_or_else(|| format!("pattern {} access range overflow", pattern.id()))?;
                    if last > max_address {
                        return Err(format!(
                            "pattern {} address exceeds device address width",
                            pattern.id()
                        ));
                    }
                    useful = useful
                        .checked_add(self.warp.access_bytes)
                        .ok_or_else(|| format!("pattern {} useful-byte overflow", pattern.id()))?;
                    let first_segment = address / self.transaction_bytes;
                    let last_segment = last / self.transaction_bytes;
                    for segment in first_segment..=last_segment {
                        segments.insert(segment);
                    }
                }
            }
            let transactions = u64::try_from(segments.len())
                .map_err(|_| "transaction count overflow".to_string())?;
            let transferred = transactions
                .checked_mul(self.transaction_bytes)
                .ok_or_else(|| format!("pattern {} transferred-byte overflow", pattern.id()))?;
            warp_metrics.push(WarpMetrics {
                warp_index: warp_index as u64,
                transactions,
                useful_bytes: useful,
                transferred_bytes: transferred,
                utilization: if transferred == 0 {
                    1.0
                } else {
                    useful.min(transferred) as f64 / transferred as f64
                },
                divergent_lanes: active_lanes.saturating_sub(1),
            });
        }
        let transactions = warp_metrics
            .iter()
            .try_fold(0u64, |sum, warp| sum.checked_add(warp.transactions))
            .ok_or_else(|| "transaction total overflow".to_string())?;
        let useful = warp_metrics
            .iter()
            .try_fold(0u64, |sum, warp| sum.checked_add(warp.useful_bytes))
            .ok_or_else(|| "useful-byte total overflow".to_string())?;
        let transferred = warp_metrics
            .iter()
            .try_fold(0u64, |sum, warp| sum.checked_add(warp.transferred_bytes))
            .ok_or_else(|| "transferred-byte total overflow".to_string())?;
        Ok(PatternMetrics {
            id: pattern.id().into(),
            transactions,
            useful_bytes: useful,
            transferred_bytes: transferred,
            utilization: if transferred == 0 {
                1.0
            } else {
                useful.min(transferred) as f64 / transferred as f64
            },
            wasted_bytes: transferred.saturating_sub(useful),
            warps: warp_metrics,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workload(pattern: Pattern) -> Workload {
        Workload {
            schema_version: 1,
            device: Device {
                id: "gpu0".into(),
                address_bits: 48,
                max_transaction_bytes: 128,
            },
            warp: Warp {
                lanes: 32,
                access_bytes: 4,
            },
            transaction_bytes: 32,
            patterns: vec![pattern],
        }
    }

    #[test]
    fn computes_hand_checked_contiguous_and_strided_costs() {
        let contiguous = workload(Pattern::Contiguous {
            id: "linear".into(),
            base: 0,
            elements_per_lane: 1,
        })
        .analyze()
        .unwrap();
        let metrics = &contiguous.patterns[0];
        assert_eq!(
            (
                metrics.transactions,
                metrics.useful_bytes,
                metrics.transferred_bytes,
                metrics.wasted_bytes
            ),
            (4, 128, 128, 0)
        );
        let strided = workload(Pattern::Strided {
            id: "stride".into(),
            base: 0,
            stride_bytes: 128,
        })
        .analyze()
        .unwrap();
        let metrics = &strided.patterns[0];
        assert_eq!(
            (
                metrics.transactions,
                metrics.useful_bytes,
                metrics.transferred_bytes,
                metrics.wasted_bytes
            ),
            (32, 128, 1024, 896)
        );
    }

    #[test]
    fn validates_hardware_and_checked_addresses() {
        let mut input = workload(Pattern::Strided {
            id: "s".into(),
            base: 0,
            stride_bytes: 4,
        });
        input.warp.lanes = 0;
        assert!(input.analyze().unwrap_err().contains("warp lanes"));
        let input = workload(Pattern::Contiguous {
            id: "o".into(),
            base: u64::MAX - 1,
            elements_per_lane: 2,
        });
        assert!(input.analyze().unwrap_err().contains("overflow"));
        let mut input = workload(Pattern::Gather {
            id: "g".into(),
            addresses: vec![0; 32],
        });
        input.transaction_bytes = 3;
        assert!(input.analyze().unwrap_err().contains("power of two"));
    }

    #[test]
    fn seeded_replay_serializes_identically() {
        let input = workload(Pattern::Gather {
            id: "seeded".into(),
            addresses: (0..32).map(|lane| ((lane * 17 % 31) * 64) as u64).collect(),
        });
        let a = serde_json::to_string(&input.analyze().unwrap()).unwrap();
        let b = serde_json::to_string(&input.analyze().unwrap()).unwrap();
        assert_eq!(a, b);
    }
}
