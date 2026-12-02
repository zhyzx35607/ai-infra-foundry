use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub m: u64,
    pub n: u64,
    pub k: u64,
    pub lhs_bits: u8,
    pub rhs_bits: u8,
    pub output_bits: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hardware {
    pub tiles: Vec<TileShape>,
    pub lhs_alignment_bytes: u64,
    pub rhs_alignment_bytes: u64,
    pub output_alignment_bytes: u64,
    pub max_accumulator_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TileShape {
    pub m: u64,
    pub n: u64,
    pub k: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub tile: TileShape,
    pub feasible: bool,
    pub rejection_reasons: Vec<String>,
    pub lhs_bytes: Option<u64>,
    pub rhs_bytes: Option<u64>,
    pub output_bytes: Option<u64>,
    pub padded_operations: Option<u64>,
    pub useful_operations: Option<u64>,
    pub padding_waste: Option<f64>,
    pub tile_utilization: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub schema_version: u32,
    pub candidates: Vec<Candidate>,
}

fn ceil_div(value: u64, divisor: u64) -> Option<u64> {
    value
        .checked_add(divisor.checked_sub(1)?)?
        .checked_div(divisor)
}

fn round_up(value: u64, alignment: u64) -> Option<u64> {
    ceil_div(value, alignment)?.checked_mul(alignment)
}

fn packed_bytes(elements: u64, bits: u8, alignment: u64) -> Option<u64> {
    let bit_count = elements.checked_mul(u64::from(bits))?;
    round_up(ceil_div(bit_count, 8)?, alignment)
}

fn assess(workload: &Workload, hardware: &Hardware, tile: &TileShape) -> Candidate {
    let mut rejection_reasons = Vec::new();
    if tile.m == 0 || tile.n == 0 || tile.k == 0 {
        rejection_reasons.push("tile dimensions must be positive".to_string());
    }
    if workload.m == 0 || workload.n == 0 || workload.k == 0 {
        rejection_reasons.push("workload dimensions must be positive".to_string());
    }
    if [workload.lhs_bits, workload.rhs_bits, workload.output_bits]
        .iter()
        .any(|bits| *bits == 0 || *bits > 64)
    {
        rejection_reasons.push("quantization widths must be in 1..=64 bits".to_string());
    }
    if [
        hardware.lhs_alignment_bytes,
        hardware.rhs_alignment_bytes,
        hardware.output_alignment_bytes,
    ]
    .contains(&0)
    {
        rejection_reasons.push("alignment requirements must be positive".to_string());
    }

    let result = (|| {
        let tile_count_m = ceil_div(workload.m, tile.m)?;
        let tile_count_n = ceil_div(workload.n, tile.n)?;
        let tile_count_k = ceil_div(workload.k, tile.k)?;
        let padded_m = tile_count_m.checked_mul(tile.m)?;
        let padded_n = tile_count_n.checked_mul(tile.n)?;
        let padded_k = tile_count_k.checked_mul(tile.k)?;
        let useful_operations = workload
            .m
            .checked_mul(workload.n)?
            .checked_mul(workload.k)?;
        let padded_operations = padded_m.checked_mul(padded_n)?.checked_mul(padded_k)?;
        let lhs_elements = workload.m.checked_mul(workload.k)?;
        let rhs_elements = workload.k.checked_mul(workload.n)?;
        let output_elements = workload.m.checked_mul(workload.n)?;
        let lhs_bytes = packed_bytes(
            lhs_elements,
            workload.lhs_bits,
            hardware.lhs_alignment_bytes,
        )?;
        let rhs_bytes = packed_bytes(
            rhs_elements,
            workload.rhs_bits,
            hardware.rhs_alignment_bytes,
        )?;
        let output_bytes = packed_bytes(
            output_elements,
            workload.output_bits,
            hardware.output_alignment_bytes,
        )?;
        let accumulator_bytes = tile.m.checked_mul(tile.n)?.checked_mul(4)?;
        if accumulator_bytes > hardware.max_accumulator_bytes {
            rejection_reasons.push(format!(
                "tile accumulator requires {accumulator_bytes} bytes, limit is {}",
                hardware.max_accumulator_bytes
            ));
        }
        Some((
            lhs_bytes,
            rhs_bytes,
            output_bytes,
            padded_operations,
            useful_operations,
        ))
    })();

    let metrics = match result {
        Some(metrics) => metrics,
        None => {
            rejection_reasons.push("size calculation overflowed".to_string());
            (0, 0, 0, 0, 0)
        }
    };
    let (lhs_bytes, rhs_bytes, output_bytes, padded_operations, useful_operations) = metrics;
    let valid = result.is_some() && rejection_reasons.is_empty();
    Candidate {
        tile: tile.clone(),
        feasible: valid,
        rejection_reasons,
        lhs_bytes: result.map(|_| lhs_bytes),
        rhs_bytes: result.map(|_| rhs_bytes),
        output_bytes: result.map(|_| output_bytes),
        padded_operations: result.map(|_| padded_operations),
        useful_operations: result.map(|_| useful_operations),
        padding_waste: result.map(|_| 1.0 - useful_operations as f64 / padded_operations as f64),
        tile_utilization: result.map(|_| useful_operations as f64 / padded_operations as f64),
    }
}

pub fn plan(workload: &Workload, hardware: &Hardware) -> Plan {
    let mut candidates: Vec<_> = hardware
        .tiles
        .iter()
        .map(|tile| assess(workload, hardware, tile))
        .collect();
    candidates.sort_by(|a, b| {
        b.feasible
            .cmp(&a.feasible)
            .then_with(|| {
                a.padding_waste
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&b.padding_waste.unwrap_or(f64::INFINITY))
            })
            .then_with(|| a.tile.m.cmp(&b.tile.m))
            .then_with(|| a.tile.n.cmp(&b.tile.n))
            .then_with(|| a.tile.k.cmp(&b.tile.k))
    });
    Plan {
        schema_version: 1,
        candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Workload, Hardware) {
        (
            Workload {
                m: 3,
                n: 5,
                k: 7,
                lhs_bits: 4,
                rhs_bits: 8,
                output_bits: 16,
            },
            Hardware {
                tiles: vec![
                    TileShape { m: 4, n: 8, k: 8 },
                    TileShape { m: 3, n: 5, k: 7 },
                ],
                lhs_alignment_bytes: 1,
                rhs_alignment_bytes: 1,
                output_alignment_bytes: 1,
                max_accumulator_bytes: 1_000,
            },
        )
    }

    #[test]
    fn computes_packed_traffic_and_edge_padding() {
        let (workload, hardware) = setup();
        let plan = plan(&workload, &hardware);
        let exact = plan
            .candidates
            .iter()
            .find(|candidate| candidate.tile.m == 3)
            .unwrap();
        assert_eq!(exact.lhs_bytes, Some(11));
        assert_eq!(exact.rhs_bytes, Some(35));
        assert_eq!(exact.output_bytes, Some(30));
        assert_eq!(exact.padding_waste, Some(0.0));
        let padded = plan
            .candidates
            .iter()
            .find(|candidate| candidate.tile.m == 4)
            .unwrap();
        assert_eq!(padded.padded_operations, Some(256));
        assert!((padded.tile_utilization.unwrap() - 105.0 / 256.0).abs() < 1e-12);
    }

    #[test]
    fn explains_constraints_and_rejects_overflow() {
        let (mut workload, mut hardware) = setup();
        hardware.max_accumulator_bytes = 1;
        let plan = plan(&workload, &hardware);
        assert!(plan
            .candidates
            .iter()
            .all(|candidate| !candidate.feasible && !candidate.rejection_reasons.is_empty()));
        workload.m = u64::MAX;
        workload.k = u64::MAX;
        let overflow = plan(&workload, &hardware);
        assert!(overflow.candidates.iter().all(|candidate| candidate
            .rejection_reasons
            .iter()
            .any(|reason| reason.contains("overflowed"))));
    }

    #[test]
    fn rankings_are_repeatable() {
        let (workload, hardware) = setup();
        assert_eq!(
            serde_json::to_vec(&plan(&workload, &hardware)).unwrap(),
            serde_json::to_vec(&plan(&workload, &hardware)).unwrap()
        );
    }
}
