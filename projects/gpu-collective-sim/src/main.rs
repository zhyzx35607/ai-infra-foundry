use clap::{Parser, ValueEnum};
use gpu_collective_sim::{simulate, synthetic_topology, Algorithm, Collective, Topology};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read},
};
#[derive(Parser)]
#[command(about = "Deterministic GPU collective cost simulator")]
struct Cli {
    #[arg(long, value_enum, default_value = "ring")]
    algorithm: AlgorithmArg,
    #[arg(long, value_enum, default_value = "all-reduce")]
    collective: CollectiveArg,
    #[arg(long, default_value_t = 8)]
    ranks: usize,
    #[arg(long, default_value_t = 1 << 20)]
    bytes: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, help = "Topology JSON path, or - to read JSON from stdin")]
    topology: Option<String>,
    #[arg(
        long,
        help = "Compare ring and tree over standard message sizes and topologies"
    )]
    benchmark: bool,
}
#[derive(Clone, Copy, ValueEnum)]
enum AlgorithmArg {
    Ring,
    Tree,
}
impl From<AlgorithmArg> for Algorithm {
    fn from(x: AlgorithmArg) -> Self {
        match x {
            AlgorithmArg::Ring => Self::Ring,
            AlgorithmArg::Tree => Self::Tree,
        }
    }
}
#[derive(Clone, Copy, ValueEnum)]
enum CollectiveArg {
    AllReduce,
    AllGather,
    ReduceScatter,
}
impl From<CollectiveArg> for Collective {
    fn from(x: CollectiveArg) -> Self {
        match x {
            CollectiveArg::AllReduce => Self::AllReduce,
            CollectiveArg::AllGather => Self::AllGather,
            CollectiveArg::ReduceScatter => Self::ReduceScatter,
        }
    }
}
#[derive(Serialize)]
struct TopologySummary {
    scenario: String,
    ranks: usize,
    directed_links: usize,
}
impl TopologySummary {
    fn new(scenario: String, topology: &Topology) -> Self {
        Self {
            scenario,
            ranks: topology.ranks.len(),
            directed_links: topology.links.len(),
        }
    }
}

#[derive(Serialize)]
struct SingleRun {
    seed: u64,
    topology: TopologySummary,
    estimate: gpu_collective_sim::Estimate,
}

#[derive(Serialize)]
struct BenchmarkScenario {
    topology: TopologySummary,
    results: Vec<gpu_collective_sim::Estimate>,
}

#[derive(Serialize)]
struct Benchmark {
    seed: u64,
    collective: Collective,
    sizes_bytes: [u64; 3],
    scenarios: Vec<BenchmarkScenario>,
}

fn read_topology(path: &str) -> Result<Topology, Box<dyn std::error::Error>> {
    let mut input = String::new();
    if path == "-" {
        io::stdin().read_to_string(&mut input)?;
        Ok(serde_json::from_str(&input)?)
    } else {
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }
}

fn synthetic_scenarios(ranks: usize, seed: u64) -> Vec<(String, Topology)> {
    let base = synthetic_topology(ranks, seed);

    let mut independent = base.clone();
    for link in &mut independent.links {
        link.contention_group.clear();
    }

    let mut shared = base.clone();
    for link in &mut shared.links {
        link.contention_group = "shared-fabric".into();
    }

    vec![
        ("two-rail-fabric".into(), base),
        ("independent-links".into(), independent),
        ("shared-fabric".into(), shared),
    ]
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let c = Cli::parse();
    let supplied_topology = c.topology.as_deref().map(read_topology).transpose()?;
    if c.benchmark {
        const SIZES: [u64; 3] = [1024, 1 << 20, 64 << 20];
        let topologies = if let Some(topology) = supplied_topology {
            vec![("provided-topology".to_owned(), topology)]
        } else {
            synthetic_scenarios(c.ranks, c.seed)
        };
        let mut scenarios = Vec::with_capacity(topologies.len());
        for (name, topology) in topologies {
            let mut results = Vec::with_capacity(SIZES.len() * 2);
            for bytes in SIZES {
                for algorithm in [Algorithm::Ring, Algorithm::Tree] {
                    results.push(simulate(&topology, c.collective.into(), algorithm, bytes)?);
                }
            }
            scenarios.push(BenchmarkScenario {
                topology: TopologySummary::new(name, &topology),
                results,
            });
        }
        let output = Benchmark {
            seed: c.seed,
            collective: c.collective.into(),
            sizes_bytes: SIZES,
            scenarios,
        };
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let (name, topology) = match supplied_topology {
            Some(topology) => ("provided-topology".to_owned(), topology),
            None => (
                "synthetic-two-rail-fabric".to_owned(),
                synthetic_topology(c.ranks, c.seed),
            ),
        };
        let result = simulate(&topology, c.collective.into(), c.algorithm.into(), c.bytes)?;
        let output = SingleRun {
            seed: c.seed,
            topology: TopologySummary::new(name, &topology),
            estimate: result,
        };
        println!("{}", serde_json::to_string_pretty(&output)?);
    }
    Ok(())
}
