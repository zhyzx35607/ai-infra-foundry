use serde::{Deserialize, Serialize};
use std::error::Error;

pub const MAX_RANKS: u32 = 1024;
pub const MAX_ELEMENTS: u64 = 1_000_000_000_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    F16,
    Bf16,
    F32,
    F64,
}
impl DType {
    pub fn bytes(self) -> u64 {
        match self {
            Self::F16 | Self::Bf16 => 2,
            Self::F32 => 4,
            Self::F64 => 8,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Model {
    pub hidden_size: u64,
    pub attention_heads: u64,
    pub sequence_length: u64,
    pub batch_size: u64,
    pub dtype: DType,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Topology {
    pub ranks: u32,
    pub link_bandwidth_bytes_per_second: f64,
    #[serde(default = "default_latency")]
    pub link_latency_seconds: f64,
}
fn default_latency() -> f64 {
    0.0
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Collective {
    AllReduce,
    ReduceScatter,
    AllGather,
    AllToAll,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    Ring,
    RecursiveDoubling,
    Direct,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Candidate {
    pub name: String,
    pub tensor_parallel_ranks: u32,
    pub algorithm: Algorithm,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub model: Model,
    pub topology: Topology,
    pub candidates: Vec<Candidate>,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct OperationCost {
    pub operation: Collective,
    pub elements_per_rank: u64,
    pub bytes_per_rank: u64,
    pub total_network_bytes: u64,
    pub phases: u32,
    pub estimated_seconds: f64,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CandidateResult {
    pub name: String,
    pub tensor_parallel_ranks: u32,
    pub algorithm: Algorithm,
    pub feasible: bool,
    pub explanation: String,
    pub bottleneck: String,
    pub operations: Vec<OperationCost>,
    pub total_seconds: f64,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub schema_version: u8,
    pub rankings: Vec<CandidateResult>,
}

impl Request {
    pub fn validate(&self) -> Result<(), Box<dyn Error>> {
        let m = &self.model;
        let t = &self.topology;
        if m.hidden_size == 0
            || m.attention_heads == 0
            || m.sequence_length == 0
            || m.batch_size == 0
            || m.hidden_size > MAX_ELEMENTS
            || m.sequence_length > MAX_ELEMENTS
            || m.batch_size > MAX_ELEMENTS
        {
            return Err("model dimensions must be positive and bounded".into());
        }
        if !m.hidden_size.is_multiple_of(m.attention_heads) {
            return Err("hidden_size must be divisible by attention_heads".into());
        }
        if t.ranks == 0
            || t.ranks > MAX_RANKS
            || !t.link_bandwidth_bytes_per_second.is_finite()
            || t.link_bandwidth_bytes_per_second <= 0.0
            || !t.link_latency_seconds.is_finite()
            || t.link_latency_seconds < 0.0
        {
            return Err("topology ranks, bandwidth, or latency are out of bounds".into());
        }
        if self.candidates.is_empty() || self.candidates.len() > 256 {
            return Err("candidates must contain 1 to 256 entries".into());
        }
        for c in &self.candidates {
            if c.name.is_empty()
                || c.name.len() > 128
                || c.tensor_parallel_ranks == 0
                || c.tensor_parallel_ranks > t.ranks
            {
                return Err("candidate name or tensor-parallel ranks are out of bounds".into());
            }
        }
        Ok(())
    }
}

fn operation(
    op: Collective,
    n: u64,
    p: u32,
    b: u64,
    alg: Algorithm,
    latency: f64,
    bandwidth: f64,
) -> OperationCost {
    if p == 1 {
        return OperationCost {
            operation: op,
            elements_per_rank: n,
            bytes_per_rank: n.saturating_mul(b),
            total_network_bytes: 0,
            phases: 0,
            estimated_seconds: 0.0,
        };
    }
    let (bytes, phases) = match (op, alg) {
        (Collective::AllReduce, Algorithm::Ring) => (
            2u64.saturating_mul(p as u64 - 1)
                .saturating_mul(n)
                .saturating_mul(b)
                / p as u64,
            2 * (p - 1),
        ),
        (Collective::AllReduce, Algorithm::RecursiveDoubling) => (
            (p as u64 - 1).saturating_mul(n).saturating_mul(b),
            p.next_power_of_two().trailing_zeros(),
        ),
        (Collective::AllReduce, Algorithm::Direct) => (
            2u64.saturating_mul(p as u64 - 1)
                .saturating_mul(n)
                .saturating_mul(b),
            2,
        ),
        (Collective::ReduceScatter, Algorithm::Ring) => (
            (p as u64 - 1).saturating_mul(n).saturating_mul(b) / p as u64,
            p - 1,
        ),
        (Collective::ReduceScatter, Algorithm::RecursiveDoubling) => (
            (p as u64 - 1).saturating_mul(n).saturating_mul(b),
            p.next_power_of_two().trailing_zeros(),
        ),
        (Collective::ReduceScatter, Algorithm::Direct) => {
            ((p as u64 - 1).saturating_mul(n).saturating_mul(b), 1)
        }
        (Collective::AllGather, Algorithm::Ring) => (
            (p as u64 - 1).saturating_mul(n).saturating_mul(b) / p as u64,
            p - 1,
        ),
        (Collective::AllGather, Algorithm::RecursiveDoubling) => (
            (p as u64 - 1).saturating_mul(n).saturating_mul(b),
            p.next_power_of_two().trailing_zeros(),
        ),
        (Collective::AllGather, Algorithm::Direct) => {
            ((p as u64 - 1).saturating_mul(n).saturating_mul(b), 1)
        }
        (Collective::AllToAll, Algorithm::Ring) => (
            (p as u64 - 1).saturating_mul(n).saturating_mul(b) / p as u64,
            p - 1,
        ),
        (Collective::AllToAll, Algorithm::RecursiveDoubling) => (
            (p as u64 - 1).saturating_mul(n).saturating_mul(b),
            p.next_power_of_two().trailing_zeros(),
        ),
        (Collective::AllToAll, Algorithm::Direct) => {
            ((p as u64 - 1).saturating_mul(n).saturating_mul(b), 1)
        }
    };
    OperationCost {
        operation: op,
        elements_per_rank: n,
        bytes_per_rank: bytes,
        total_network_bytes: bytes.saturating_mul(p as u64),
        phases,
        estimated_seconds: latency * phases as f64 + bytes as f64 / bandwidth,
    }
}

pub fn plan(req: &Request) -> Result<Report, Box<dyn Error>> {
    req.validate()?;
    let m = &req.model;
    let mut results = Vec::new();
    for c in &req.candidates {
        let p = c.tensor_parallel_ranks;
        let b = m.dtype.bytes();
        let elements = m
            .batch_size
            .saturating_mul(m.sequence_length)
            .saturating_mul(m.hidden_size);
        let divisible =
            m.hidden_size.is_multiple_of(p as u64) && m.attention_heads.is_multiple_of(p as u64);
        let per_rank = elements.div_ceil(p as u64);
        let ops = [
            Collective::AllReduce,
            Collective::ReduceScatter,
            Collective::AllGather,
            Collective::AllToAll,
        ]
        .into_iter()
        .map(|op| {
            operation(
                op,
                per_rank,
                p,
                b,
                c.algorithm,
                req.topology.link_latency_seconds,
                req.topology.link_bandwidth_bytes_per_second,
            )
        })
        .collect::<Vec<_>>();
        let total_seconds = ops.iter().map(|x| x.estimated_seconds).sum();
        let bottleneck = ops
            .iter()
            .max_by(|a, b| a.estimated_seconds.total_cmp(&b.estimated_seconds))
            .map(|x| {
                match x.operation {
                    Collective::AllReduce => "all_reduce",
                    Collective::ReduceScatter => "reduce_scatter",
                    Collective::AllGather => "all_gather",
                    Collective::AllToAll => "all_to_all",
                }
                .to_owned()
            })
            .unwrap_or_else(|| "none".into());
        let explanation = if p == 1 {
            "single rank: no collective network traffic".into()
        } else if divisible {
            "hidden size and attention heads divide evenly across ranks".into()
        } else {
            "non-divisible tensor-parallel layout requires padding or uneven shards".into()
        };
        results.push(CandidateResult {
            name: c.name.clone(),
            tensor_parallel_ranks: p,
            algorithm: c.algorithm,
            feasible: divisible,
            explanation,
            bottleneck,
            operations: ops,
            total_seconds,
        });
    }
    results.sort_by(|a, b| {
        a.feasible
            .cmp(&b.feasible)
            .reverse()
            .then_with(|| a.total_seconds.total_cmp(&b.total_seconds))
            .then_with(|| a.tensor_parallel_ranks.cmp(&b.tensor_parallel_ranks))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| format!("{:?}", a.algorithm).cmp(&format!("{:?}", b.algorithm)))
    });
    Ok(Report {
        schema_version: 1,
        rankings: results,
    })
}
pub fn plan_json(input: &str) -> Result<Report, Box<dyn Error>> {
    let req: Request = serde_json::from_str(input)?;
    plan(&req)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(ranks: u32, bw: f64) -> Request {
        Request {
            model: Model {
                hidden_size: 4096,
                attention_heads: 32,
                sequence_length: 2048,
                batch_size: 4,
                dtype: DType::Bf16,
            },
            topology: Topology {
                ranks: 64,
                link_bandwidth_bytes_per_second: bw,
                link_latency_seconds: 1e-6,
            },
            candidates: vec![Candidate {
                name: "tp".into(),
                tensor_parallel_ranks: ranks,
                algorithm: Algorithm::Ring,
            }],
        }
    }
    #[test]
    fn single_rank_has_no_network_and_collective_bytes_scale_with_bandwidth() {
        let one = plan(&req(1, 1e9)).unwrap();
        assert!(one.rankings[0]
            .operations
            .iter()
            .all(|o| o.total_network_bytes == 0 && o.phases == 0));
        let slow = plan(&req(8, 1e8)).unwrap();
        let fast = plan(&req(8, 1e9)).unwrap();
        assert!(slow.rankings[0].total_seconds > fast.rankings[0].total_seconds);
        let ar = &fast.rankings[0].operations[0];
        assert_eq!(
            ar.total_network_bytes,
            2 * (8 - 1) as u64 * (4 * 2048 * 4096 / 8) * 2
        );
    }
    #[test]
    fn non_divisible_is_explained_and_ranking_is_stable() {
        let mut r = req(64, 1e9);
        r.candidates = vec![
            Candidate {
                name: "z".into(),
                tensor_parallel_ranks: 3,
                algorithm: Algorithm::Direct,
            },
            Candidate {
                name: "a".into(),
                tensor_parallel_ranks: 4,
                algorithm: Algorithm::Ring,
            },
        ];
        r.model.hidden_size = 4092;
        r.model.attention_heads = 31;
        let a = plan(&r).unwrap();
        let b = plan(&r).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert!(!a.rankings[0].feasible);
        assert!(a
            .rankings
            .iter()
            .any(|x| x.explanation.contains("non-divisible")));
    }
}
