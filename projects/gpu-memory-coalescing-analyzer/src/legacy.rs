use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub device: Device,
    pub warp: Warp,
    pub transaction_bytes: u64,
    pub scenarios: Vec<Scenario>,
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
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    pub instructions: Vec<Instruction>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Instruction {
    pub id: String,
    pub shape: Vec<u64>,
    pub strides: Vec<u64>,
    pub element_bytes: u64,
    pub base_address: u64,
    pub address_alignment: u64,
    pub lane_mapping: Vec<u64>,
    #[serde(default)]
    pub mask: Vec<bool>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InstructionMetrics {
    pub id: String,
    pub accesses: u64,
    pub active_lanes: u32,
    pub unique_sectors: u64,
    pub bytes_requested: u64,
    pub bytes_transferred: u64,
    pub amplification: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ScenarioMetrics {
    pub id: String,
    pub instructions: Vec<InstructionMetrics>,
    pub unique_sectors: u64,
    pub bytes_requested: u64,
    pub bytes_transferred: u64,
    pub amplification: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Analysis {
    pub schema_version: u32,
    pub device_id: String,
    pub warp_lanes: u32,
    pub transaction_bytes: u64,
    pub scenarios: Vec<ScenarioMetrics>,
    pub layout_hints: Vec<String>,
}

impl Workload {
    pub fn analyze(&self) -> Result<Analysis, String> {
        if self.schema_version != 1 {
            return Err("unsupported schema_version".into());
        }
        if self.device.id.is_empty() {
            return Err("device ID must not be empty".into());
        }
        if !(1..=64).contains(&self.device.address_bits) {
            return Err("address_bits must be in 1..=64".into());
        }
        if !self.device.max_transaction_bytes.is_power_of_two()
            || self.device.max_transaction_bytes == 0
        {
            return Err("max_transaction_bytes must be a positive power of two".into());
        }
        if self.warp.lanes == 0 || self.warp.lanes > 1024 {
            return Err("warp lanes must be in 1..=1024".into());
        }
        if !self.transaction_bytes.is_power_of_two()
            || self.transaction_bytes == 0
            || self.transaction_bytes > self.device.max_transaction_bytes
        {
            return Err("transaction_bytes must be a power of two within device maximum".into());
        }
        if self.scenarios.is_empty() || self.scenarios.len() > 64 {
            return Err("scenario count must be in 1..=64".into());
        }
        let mut scenario_ids = BTreeSet::new();
        let mut scenarios = Vec::new();
        for scenario in &self.scenarios {
            if scenario.id.is_empty() || !scenario_ids.insert(&scenario.id) {
                return Err("scenario IDs must be nonempty and unique".into());
            }
            if scenario.instructions.is_empty() || scenario.instructions.len() > 256 {
                return Err(format!(
                    "scenario {} instruction count must be in 1..=256",
                    scenario.id
                ));
            }
            let mut instruction_ids = BTreeSet::new();
            let mut instructions = Vec::new();
            for instruction in &scenario.instructions {
                if instruction.id.is_empty() || !instruction_ids.insert(&instruction.id) {
                    return Err(format!(
                        "scenario {} instruction IDs must be nonempty and unique",
                        scenario.id
                    ));
                }
                instructions.push(self.analyze_instruction(instruction)?);
            }
            let totals = sum_metrics(
                instructions
                    .iter()
                    .map(|m| (m.unique_sectors, m.bytes_requested, m.bytes_transferred)),
            )?;
            scenarios.push(ScenarioMetrics {
                id: scenario.id.clone(),
                instructions,
                unique_sectors: totals.0,
                bytes_requested: totals.1,
                bytes_transferred: totals.2,
                amplification: ratio(totals.2, totals.1),
            });
        }
        let layout_hints = if scenarios.iter().any(|s| s.amplification > 1.0) {
            vec!["Evaluate mapping adjacent lanes to adjacent elements, vectorizing per-lane accesses, or changing tile strides to reduce sector count".into()]
        } else {
            Vec::new()
        };
        Ok(Analysis {
            schema_version: 1,
            device_id: self.device.id.clone(),
            warp_lanes: self.warp.lanes,
            transaction_bytes: self.transaction_bytes,
            scenarios,
            layout_hints,
        })
    }

    fn analyze_instruction(&self, instruction: &Instruction) -> Result<InstructionMetrics, String> {
        let prefix = format!("instruction {}", instruction.id);
        if instruction.shape.is_empty()
            || instruction.shape.len() != instruction.strides.len()
            || instruction.shape.len() > 16
        {
            return Err(format!(
                "{prefix} shape and strides must have equal rank in 1..=16"
            ));
        }
        if instruction.shape.contains(&0) {
            return Err(format!("{prefix} dimensions must be positive"));
        }
        if instruction.element_bytes == 0 {
            return Err(format!("{prefix} element_bytes must be positive"));
        }
        if instruction.address_alignment == 0
            || !instruction.address_alignment.is_power_of_two()
            || !instruction
                .base_address
                .is_multiple_of(instruction.address_alignment)
        {
            return Err(format!(
                "{prefix} base address violates power-of-two address_alignment"
            ));
        }
        if instruction.lane_mapping.len() != self.warp.lanes as usize {
            return Err(format!(
                "{prefix} lane_mapping must contain one flattened tensor index per lane"
            ));
        }
        if !instruction.mask.is_empty() && instruction.mask.len() != self.warp.lanes as usize {
            return Err(format!(
                "{prefix} mask must be empty or contain one value per lane"
            ));
        }
        let elements = instruction
            .shape
            .iter()
            .try_fold(1u64, |n, d| n.checked_mul(*d))
            .ok_or_else(|| format!("{prefix} shape product overflow"))?;
        let max_address = if self.device.address_bits == 64 {
            u64::MAX
        } else {
            (1u64 << self.device.address_bits) - 1
        };
        let mut sector_ranges = Vec::new();
        let mut bytes_requested = 0u64;
        let mut active_lanes = 0u32;
        let mut accesses = 0u64;
        for (lane, &flat_index) in instruction.lane_mapping.iter().enumerate() {
            if !instruction.mask.is_empty() && !instruction.mask[lane] {
                continue;
            }
            if flat_index >= elements {
                return Err(format!(
                    "{prefix} lane {lane} index is outside tensor shape"
                ));
            }
            active_lanes += 1;
            let mut remainder = flat_index;
            let mut offset = 0u64;
            for dimension in (0..instruction.shape.len()).rev() {
                let coordinate = remainder % instruction.shape[dimension];
                remainder /= instruction.shape[dimension];
                offset = offset
                    .checked_add(
                        coordinate
                            .checked_mul(instruction.strides[dimension])
                            .ok_or_else(|| format!("{prefix} address overflow"))?,
                    )
                    .ok_or_else(|| format!("{prefix} address overflow"))?;
            }
            let address = instruction
                .base_address
                .checked_add(offset)
                .ok_or_else(|| format!("{prefix} address overflow"))?;
            let last = address
                .checked_add(instruction.element_bytes - 1)
                .ok_or_else(|| format!("{prefix} access range overflow"))?;
            if last > max_address {
                return Err(format!("{prefix} address exceeds device address width"));
            }
            bytes_requested = bytes_requested
                .checked_add(instruction.element_bytes)
                .ok_or_else(|| format!("{prefix} requested-byte overflow"))?;
            accesses = accesses
                .checked_add(1)
                .ok_or_else(|| format!("{prefix} access count overflow"))?;
            sector_ranges.push((
                address / self.transaction_bytes,
                last / self.transaction_bytes,
            ));
        }
        sector_ranges.sort_unstable();
        let mut unique_sectors = 0u64;
        let mut current: Option<(u64, u64)> = None;
        for (first, last) in sector_ranges {
            match current {
                Some((range_first, range_last)) if first <= range_last.saturating_add(1) => {
                    current = Some((range_first, range_last.max(last)));
                }
                Some((range_first, range_last)) => {
                    unique_sectors = unique_sectors
                        .checked_add(range_last - range_first + 1)
                        .ok_or_else(|| format!("{prefix} sector count overflow"))?;
                    current = Some((first, last));
                }
                None => current = Some((first, last)),
            }
        }
        if let Some((first, last)) = current {
            unique_sectors = unique_sectors
                .checked_add(last - first + 1)
                .ok_or_else(|| format!("{prefix} sector count overflow"))?;
        }
        let bytes_transferred = unique_sectors
            .checked_mul(self.transaction_bytes)
            .ok_or_else(|| format!("{prefix} transferred-byte overflow"))?;
        Ok(InstructionMetrics {
            id: instruction.id.clone(),
            accesses,
            active_lanes,
            unique_sectors,
            bytes_requested,
            bytes_transferred,
            amplification: ratio(bytes_transferred, bytes_requested),
        })
    }
}

fn sum_metrics(
    mut values: impl Iterator<Item = (u64, u64, u64)>,
) -> Result<(u64, u64, u64), String> {
    values.try_fold((0u64, 0u64, 0u64), |sum, item| {
        Ok((
            sum.0.checked_add(item.0).ok_or("sector total overflow")?,
            sum.1
                .checked_add(item.1)
                .ok_or("requested-byte total overflow")?,
            sum.2
                .checked_add(item.2)
                .ok_or("transferred-byte total overflow")?,
        ))
    })
}

fn ratio(transferred: u64, requested: u64) -> f64 {
    if requested == 0 {
        0.0
    } else {
        transferred as f64 / requested as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(strides: Vec<u64>, base: u64, map: Vec<u64>, mask: Vec<bool>) -> Workload {
        Workload {
            schema_version: 1,
            device: Device {
                id: "gpu".into(),
                address_bits: 48,
                max_transaction_bytes: 128,
            },
            warp: Warp {
                lanes: map.len() as u32,
            },
            transaction_bytes: 32,
            scenarios: vec![Scenario {
                id: "candidate".into(),
                instructions: vec![Instruction {
                    id: "load".into(),
                    shape: vec![64],
                    strides,
                    element_bytes: 4,
                    base_address: base,
                    address_alignment: 4,
                    lane_mapping: map,
                    mask,
                }],
            }],
        }
    }
    fn metric(w: Workload) -> InstructionMetrics {
        w.analyze().unwrap().scenarios[0].instructions[0].clone()
    }
    #[test]
    fn hand_calculated_contiguous_strided_misaligned_and_masked_accesses() {
        assert_eq!(
            (
                metric(input(vec![4], 0, (0..32).collect(), vec![])).unique_sectors,
                metric(input(vec![4], 0, (0..32).collect(), vec![])).bytes_transferred
            ),
            (4, 128)
        );
        assert_eq!(
            metric(input(vec![128], 0, (0..32).collect(), vec![])).unique_sectors,
            32
        );
        assert_eq!(
            metric(input(vec![4], 4, (0..8).collect(), vec![])).unique_sectors,
            2
        );
        assert_eq!(
            metric(input(
                vec![4],
                0,
                (0..8).collect(),
                vec![true, true, true, true, false, false, false, false]
            ))
            .unique_sectors,
            1
        );
    }
    #[test]
    fn rejects_overflow_and_bad_indices_and_is_deterministic() {
        let mut w = input(vec![u64::MAX], 4, vec![1], vec![]);
        assert!(w.analyze().unwrap_err().contains("overflow"));
        w = input(vec![4], 0, vec![64], vec![]);
        assert!(w.analyze().unwrap_err().contains("outside tensor shape"));
        let mut narrow = input(vec![4], 0, vec![0], vec![]);
        narrow.device.address_bits = 8;
        narrow.scenarios[0].instructions[0].base_address = 256;
        narrow.scenarios[0].instructions[0].address_alignment = 4;
        assert!(narrow.analyze().unwrap_err().contains("address width"));
        let w = input(
            vec![4],
            0,
            (0..32).map(|i| (i * 17 % 31) as u64).collect(),
            vec![],
        );
        assert_eq!(
            serde_json::to_vec(&w.analyze().unwrap()).unwrap(),
            serde_json::to_vec(&w.analyze().unwrap()).unwrap()
        );
    }
}
