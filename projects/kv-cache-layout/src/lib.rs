use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ElementFormat {
    Fp16,
    Bf16,
    Int8,
    Int4,
}

impl ElementFormat {
    fn bits(self) -> u64 {
        match self {
            Self::Fp16 | Self::Bf16 => 16,
            Self::Int8 => 8,
            Self::Int4 => 4,
        }
    }

    fn quantized(self) -> bool {
        matches!(self, Self::Int8 | Self::Int4)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Model {
    pub layers: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
    pub sequence_blocks: u64,
    pub block_tokens: u64,
    pub format: ElementFormat,
    #[serde(default = "default_metadata_group")]
    pub metadata_group_elements: u64,
}

fn default_metadata_group() -> u64 {
    group_default()
}
fn group_default() -> u64 {
    128
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    pub capacity_bytes: u64,
    pub base_address: u64,
    pub alignment_bytes: u64,
    pub region_alignment_bytes: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Contiguous,
    HeadInterleaved,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Region {
    pub layer: u64,
    pub head: u64,
    pub block: u64,
    pub address: u64,
    pub size_bytes: u64,
    pub payload_bytes: u64,
    pub scale_bytes: u64,
    pub zero_point_bytes: u64,
    pub padding_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Report {
    pub placement: Placement,
    pub capacity_bytes: u64,
    pub requested_blocks: u64,
    pub placed_blocks: u64,
    pub rejected_blocks: u64,
    pub payload_bytes: u64,
    pub scale_bytes: u64,
    pub zero_point_bytes: u64,
    pub padding_bytes: u64,
    pub fragmentation_bytes: u64,
    pub regions: Vec<Region>,
}

#[derive(Debug)]
pub enum PlanError {
    Invalid(&'static str),
    Overflow,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid input: {message}"),
            Self::Overflow => write!(f, "layout arithmetic overflow"),
        }
    }
}
impl std::error::Error for PlanError {}

fn add(a: u64, b: u64) -> Result<u64, PlanError> {
    a.checked_add(b).ok_or(PlanError::Overflow)
}
fn mul(a: u64, b: u64) -> Result<u64, PlanError> {
    a.checked_mul(b).ok_or(PlanError::Overflow)
}
fn align(value: u64, alignment: u64) -> Result<u64, PlanError> {
    let rem = value % alignment;
    if rem == 0 {
        Ok(value)
    } else {
        add(value, alignment - rem)
    }
}

/// Plans aligned KV-cache regions for the requested placement.
///
/// # Errors
///
/// Returns [`PlanError::Invalid`] for zero dimensions or alignments and when
/// the placement produces overlapping addresses. Returns [`PlanError::Overflow`]
/// when size or address arithmetic exceeds `u64`.
pub fn plan(model: &Model, device: &Device, placement: Placement) -> Result<Report, PlanError> {
    if model.layers == 0
        || model.kv_heads == 0
        || model.head_dim == 0
        || model.sequence_blocks == 0
        || model.block_tokens == 0
    {
        return Err(PlanError::Invalid(
            "dimensions and block counts must be nonzero",
        ));
    }
    if device.alignment_bytes == 0 || device.region_alignment_bytes == 0 {
        return Err(PlanError::Invalid("alignments must be nonzero"));
    }
    if model.format.quantized() && model.metadata_group_elements == 0 {
        return Err(PlanError::Invalid("metadata group size must be nonzero"));
    }
    let elems = mul(model.block_tokens, model.head_dim)?;
    let payload = add(mul(elems, model.format.bits())?, 7)? / 8;
    let groups = if model.format.quantized() {
        add(elems, model.metadata_group_elements - 1)? / model.metadata_group_elements
    } else {
        0
    };
    let scale = mul(groups, 4)?;
    let zero = if model.format.quantized() { groups } else { 0 };
    let raw = add(add(payload, scale)?, zero)?;
    let alignment = device.alignment_bytes.max(device.region_alignment_bytes);
    let stride = align(raw, alignment)?;
    let count = mul(mul(model.layers, model.kv_heads)?, model.sequence_blocks)?;
    let mut report = Report {
        placement,
        capacity_bytes: device.capacity_bytes,
        requested_blocks: count,
        placed_blocks: 0,
        rejected_blocks: 0,
        payload_bytes: 0,
        scale_bytes: 0,
        zero_point_bytes: 0,
        padding_bytes: 0,
        fragmentation_bytes: 0,
        regions: Vec::new(),
    };
    let mut occupied = BTreeSet::new();
    for layer in 0..model.layers {
        for block in 0..model.sequence_blocks {
            for head in 0..model.kv_heads {
                let logical = match placement {
                    Placement::Contiguous => {
                        (layer * model.sequence_blocks + block) * model.kv_heads + head
                    }
                    Placement::HeadInterleaved => {
                        (layer * model.kv_heads + head) * model.sequence_blocks + block
                    }
                };
                let Ok(offset) = mul(logical, stride).and_then(|v| add(device.base_address, v)) else {
                    return Err(PlanError::Overflow);
                };
                let address = align(offset, alignment)?;
                let end = add(address, stride)?;
                let capacity_end = add(device.base_address, device.capacity_bytes)?;
                if end > capacity_end {
                    report.rejected_blocks = add(report.rejected_blocks, 1)?;
                    continue;
                }
                if !occupied.insert(address) {
                    return Err(PlanError::Invalid(
                        "placement generated overlapping addresses",
                    ));
                }
                report.placed_blocks = add(report.placed_blocks, 1)?;
                report.payload_bytes = add(report.payload_bytes, payload)?;
                report.scale_bytes = add(report.scale_bytes, scale)?;
                report.zero_point_bytes = add(report.zero_point_bytes, zero)?;
                report.padding_bytes = add(report.padding_bytes, stride - raw)?;
                report.regions.push(Region {
                    layer,
                    head,
                    block,
                    address,
                    size_bytes: stride,
                    payload_bytes: payload,
                    scale_bytes: scale,
                    zero_point_bytes: zero,
                    padding_bytes: stride - raw,
                });
            }
        }
    }
    report.fragmentation_bytes = report.padding_bytes;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> (Model, Device) {
        (
            Model {
                layers: 2,
                kv_heads: 3,
                head_dim: 64,
                sequence_blocks: 4,
                block_tokens: 16,
                format: ElementFormat::Int4,
                metadata_group_elements: 128,
            },
            Device {
                capacity_bytes: 1_000_000,
                base_address: 4096,
                alignment_bytes: 256,
                region_alignment_bytes: 128,
            },
        )
    }

    #[test]
    fn layouts_are_aligned_disjoint_and_reproducible() {
        let (model, device) = input();
        for placement in [Placement::Contiguous, Placement::HeadInterleaved] {
            let first = plan(&model, &device, placement).unwrap();
            let second = plan(&model, &device, placement).unwrap();
            assert_eq!(
                serde_json::to_vec(&first).unwrap(),
                serde_json::to_vec(&second).unwrap()
            );
            let mut regions = first.regions.clone();
            regions.sort_by_key(|r| r.address);
            for pair in regions.windows(2) {
                assert!(pair[0].address + pair[0].size_bytes <= pair[1].address);
            }
            for region in regions {
                assert_eq!(region.address % 256, 0);
                assert!(
                    region.address + region.size_bytes
                        <= device.base_address + device.capacity_bytes
                );
            }
        }
    }

    #[test]
    fn capacity_rejects_whole_blocks_and_reports_components() {
        let (model, mut device) = input();
        device.capacity_bytes = 900;
        let report = plan(&model, &device, Placement::Contiguous).unwrap();
        assert!(report.rejected_blocks > 0);
        assert_eq!(
            report.placed_blocks + report.rejected_blocks,
            report.requested_blocks
        );
        assert!(report.scale_bytes > 0 && report.zero_point_bytes > 0 && report.padding_bytes > 0);
    }

    #[test]
    fn overflow_is_reported() {
        let mut model = input().0;
        model.layers = u64::MAX;
        let device = input().1;
        assert!(matches!(
            plan(&model, &device, Placement::Contiguous),
            Err(PlanError::Overflow)
        ));
    }
}
