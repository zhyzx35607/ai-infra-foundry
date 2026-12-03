use crate::execution::{
    execute_optimized, execute_reference, ExecutionError, ExecutionResult, Tensor,
};
use crate::graph::{Graph, Node};
use serde::Serialize;
use std::collections::HashMap;

pub const ABSOLUTE_TOLERANCE: f32 = 1.0e-5;
pub const RELATIVE_TOLERANCE: f32 = 1.0e-5;

#[derive(Clone, Debug, Serialize)]
pub struct VerificationReport {
    pub seed: u64,
    pub graphs_requested: usize,
    pub graphs_verified: usize,
    pub absolute_tolerance: f32,
    pub relative_tolerance: f32,
    pub rejected_incompatible_shape: bool,
    pub fusion_fixture: FixtureReport,
}

#[derive(Clone, Debug, Serialize)]
pub struct FixtureReport {
    pub reference_dispatches: usize,
    pub optimized_dispatches: usize,
    pub reference_intermediate_allocations: usize,
    pub optimized_intermediate_allocations: usize,
    pub peak_live_bytes_reference: usize,
    pub peak_live_bytes_optimized: usize,
    pub output_elements: usize,
}

pub fn verify_seeded(seed: u64, graph_count: usize) -> Result<VerificationReport, String> {
    if graph_count == 0 || graph_count > 100_000 {
        return Err("graphs must be between 1 and 100000".into());
    }
    let mut rng = SeededRng::new(seed);
    for index in 0..graph_count {
        let graph = generated_graph(index, &mut rng);
        graph
            .infer()
            .map_err(|error| format!("generated graph {index} did not validate: {error}"))?;
        let inputs = generated_inputs(&graph, &mut rng)?;
        compare_execution(&graph, &inputs)
            .map_err(|error| format!("graph {index} failed equivalence: {error}"))?;
    }

    let rejected_incompatible_shape = rejects_incompatible_shape()?;
    let fixture_graph: Graph = serde_json::from_str(include_str!("../fixtures/fusion.json"))
        .map_err(|error| format!("invalid fusion fixture: {error}"))?;
    fixture_graph
        .infer()
        .map_err(|error| format!("fusion fixture is invalid: {error}"))?;
    let fixture_inputs = generated_inputs(&fixture_graph, &mut rng)?;
    let reference = execute_reference(&fixture_graph, &fixture_inputs)
        .map_err(|error| format!("fusion reference failed: {error}"))?;
    let optimized = execute_optimized(&fixture_graph, &fixture_inputs)
        .map_err(|error| format!("fusion optimized execution failed: {error}"))?;
    compare_results(&reference, &optimized)?;
    if optimized.dispatch_count >= reference.dispatch_count {
        return Err(format!(
            "fusion fixture did not reduce dispatches: reference {}, optimized {}",
            reference.dispatch_count, optimized.dispatch_count
        ));
    }
    if optimized.intermediate_allocations >= reference.intermediate_allocations {
        return Err(format!(
            "fusion fixture did not reduce intermediate allocations: reference {}, optimized {}",
            reference.intermediate_allocations, optimized.intermediate_allocations
        ));
    }
    let output_elements = fixture_graph
        .infer()
        .map_err(|error| error.to_string())?
        .shapes["out"]
        .iter()
        .product();

    Ok(VerificationReport {
        seed,
        graphs_requested: graph_count,
        graphs_verified: graph_count,
        absolute_tolerance: ABSOLUTE_TOLERANCE,
        relative_tolerance: RELATIVE_TOLERANCE,
        rejected_incompatible_shape,
        fusion_fixture: FixtureReport {
            reference_dispatches: reference.dispatch_count,
            optimized_dispatches: optimized.dispatch_count,
            reference_intermediate_allocations: reference.intermediate_allocations,
            optimized_intermediate_allocations: optimized.intermediate_allocations,
            peak_live_bytes_reference: reference.peak_live_bytes,
            peak_live_bytes_optimized: optimized.peak_live_bytes,
            output_elements,
        },
    })
}

pub fn compare_execution(
    graph: &Graph,
    inputs: &HashMap<String, Tensor>,
) -> Result<(ExecutionResult, ExecutionResult), String> {
    let reference = execute_reference(graph, inputs).map_err(|error| error.to_string())?;
    let optimized = execute_optimized(graph, inputs).map_err(|error| error.to_string())?;
    compare_results(&reference, &optimized)?;
    Ok((reference, optimized))
}

pub fn compare_results(
    reference: &ExecutionResult,
    optimized: &ExecutionResult,
) -> Result<(), String> {
    if reference.outputs.len() != optimized.outputs.len() {
        return Err("reference and optimized output names differ".into());
    }
    for (name, reference_tensor) in &reference.outputs {
        let optimized_tensor = optimized
            .outputs
            .get(name)
            .ok_or_else(|| format!("optimized execution omitted output '{name}'"))?;
        if reference_tensor.shape != optimized_tensor.shape {
            return Err(format!("output '{name}' has different shapes"));
        }
        if reference_tensor.data.len() != optimized_tensor.data.len() {
            return Err(format!("output '{name}' has different element counts"));
        }
        for (index, (&expected, &actual)) in reference_tensor
            .data
            .iter()
            .zip(&optimized_tensor.data)
            .enumerate()
        {
            if expected == actual || (expected.is_nan() && actual.is_nan()) {
                continue;
            }
            let difference = (expected - actual).abs();
            let tolerance = ABSOLUTE_TOLERANCE + RELATIVE_TOLERANCE * expected.abs();
            if !difference.is_finite() || difference > tolerance {
                return Err(format!(
                    "output '{name}' element {index} differs: reference {expected:?}, optimized {actual:?}, tolerance {tolerance}"
                ));
            }
        }
    }
    Ok(())
}

pub fn seeded_inputs(graph: &Graph, seed: u64) -> Result<HashMap<String, Tensor>, String> {
    let mut rng = SeededRng::new(seed);
    generated_inputs(graph, &mut rng)
}

fn generated_graph(index: usize, rng: &mut SeededRng) -> Graph {
    let rows = rng.range(1, 5);
    let columns = rng.range(1, 5);
    let inner = rng.range(1, 5);
    match index % 4 {
        0 => Graph {
            inputs: vec![
                input("x", vec![rows, columns]),
                input("bias", vec![columns]),
            ],
            constants: vec![constant("gain", vec![], vec![0.5])],
            nodes: vec![
                add("shifted", "x", "bias"),
                mul("scaled", "shifted", "gain"),
                add("out", "scaled", "bias"),
            ],
            outputs: vec!["out".into()],
        },
        1 => Graph {
            inputs: vec![
                input("left", vec![rows, inner]),
                input("right", vec![inner, columns]),
            ],
            constants: vec![],
            nodes: vec![
                Node {
                    id: "product".into(),
                    op: crate::graph::Op::MatMul {
                        lhs: "left".into(),
                        rhs: "right".into(),
                    },
                },
                Node {
                    id: "out".into(),
                    op: crate::graph::Op::ReduceSum {
                        input: "product".into(),
                        axes: vec![1],
                        keep_dims: false,
                    },
                },
            ],
            outputs: vec!["out".into()],
        },
        2 => Graph {
            inputs: vec![input("matrix", vec![rows, columns])],
            constants: vec![],
            nodes: vec![
                Node {
                    id: "transposed".into(),
                    op: crate::graph::Op::Transpose {
                        input: "matrix".into(),
                        axes: vec![1, 0],
                    },
                },
                Node {
                    id: "out".into(),
                    op: crate::graph::Op::Reshape {
                        input: "transposed".into(),
                        shape: vec![rows * columns],
                    },
                },
            ],
            outputs: vec!["out".into()],
        },
        _ => Graph {
            inputs: vec![input("x", vec![rows, columns]), input("row", vec![rows, 1])],
            constants: vec![constant("bias", vec![], vec![0.125])],
            nodes: vec![add("sum", "x", "row"), add("out", "sum", "bias")],
            outputs: vec!["out".into()],
        },
    }
}

fn generated_inputs(graph: &Graph, rng: &mut SeededRng) -> Result<HashMap<String, Tensor>, String> {
    graph
        .inputs
        .iter()
        .map(|input| {
            let elements = input.shape.iter().product();
            let data = (0..elements)
                .map(|_| (rng.unit_f32() * 2.0) - 1.0)
                .collect();
            let tensor = Tensor::new(input.shape.clone(), data).map_err(exec_error_to_string)?;
            Ok((input.name.clone(), tensor))
        })
        .collect()
}

fn rejects_incompatible_shape() -> Result<bool, String> {
    let graph = Graph {
        inputs: vec![input("left", vec![2, 3]), input("right", vec![4])],
        constants: Vec::new(),
        nodes: vec![add("out", "left", "right")],
        outputs: vec!["out".into()],
    };
    match graph.infer() {
        Ok(_) => Err("incompatible shape fixture was accepted".into()),
        Err(_) => Ok(true),
    }
}

fn input(name: &str, shape: Vec<usize>) -> crate::graph::InputDef {
    crate::graph::InputDef {
        name: name.into(),
        shape,
    }
}

fn constant(name: &str, shape: Vec<usize>, data: Vec<f32>) -> crate::graph::ConstantDef {
    crate::graph::ConstantDef {
        name: name.into(),
        shape,
        data,
    }
}

fn add(id: &str, lhs: &str, rhs: &str) -> crate::graph::Node {
    crate::graph::Node {
        id: id.into(),
        op: crate::graph::Op::Add {
            lhs: lhs.into(),
            rhs: rhs.into(),
        },
    }
}

fn mul(id: &str, lhs: &str, rhs: &str) -> crate::graph::Node {
    crate::graph::Node {
        id: id.into(),
        op: crate::graph::Op::Mul {
            lhs: lhs.into(),
            rhs: rhs.into(),
        },
    }
}

fn exec_error_to_string(error: ExecutionError) -> String {
    error.to_string()
}

struct SeededRng(u64);

impl SeededRng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        value ^ (value >> 31)
    }

    fn range(&mut self, minimum: usize, maximum_exclusive: usize) -> usize {
        minimum + (self.next_u64() as usize % (maximum_exclusive - minimum))
    }

    fn unit_f32(&mut self) -> f32 {
        let value = (self.next_u64() >> 40) as u32;
        value as f32 / ((1u32 << 24) as f32)
    }
}
