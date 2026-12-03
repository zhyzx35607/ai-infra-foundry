use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tensor_rewrite_vm::{compilation_stats, execute_optimized_graph, optimize, Graph};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let command = arguments.next().ok_or_else(|| usage().to_owned())?;
    let remaining: Vec<String> = arguments.collect();
    match command.as_str() {
        "compile" => compile_command(&remaining),
        "run" => run_command(&remaining),
        "verify" => verify_command(&remaining),
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(format!("unknown command '{command}'\n{}", usage())),
    }
}

fn compile_command(arguments: &[String]) -> Result<(), String> {
    let path = graph_argument(arguments)?;
    let graph = read_graph(path)?;
    let inferred = graph.infer().map_err(|error| error.to_string())?;
    let optimized = optimize(&graph).map_err(|error| error.to_string())?;
    let compiled = compilation_stats(&optimized.graph).map_err(|error| error.to_string())?;
    let output = json!({
        "graph": graph,
        "inferred_shapes": inferred.shapes,
        "optimized_graph": optimized.graph,
        "optimization": {
            "constant_folds": optimized.folded_constants,
            "common_subexpressions": optimized.common_subexpressions,
            "identity_rewrites": optimized.identity_rewrites,
            "decisions": optimized.decisions
        },
        "compiled": {
            "dispatch_count": compiled.dispatch_count,
            "fused_groups": compiled.fused_groups,
            "fused_elementwise_nodes": compiled.fused_elementwise_nodes,
            "planned_intermediate_buffers": compiled.planned_intermediate_buffers,
            "decisions": compiled.decisions
        }
    });
    print_json(output)
}

fn run_command(arguments: &[String]) -> Result<(), String> {
    let path = graph_argument(arguments)?;
    let graph = read_graph(path)?;
    let seed = option_value(arguments, "--seed")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| "--seed must be an unsigned integer".to_owned())
        })
        .transpose()?
        .unwrap_or(48);
    let inputs = tensor_rewrite_vm::verify::seeded_inputs(&graph, seed)?;
    let optimized = optimize(&graph).map_err(|error| error.to_string())?;
    let compiled = compilation_stats(&optimized.graph).map_err(|error| error.to_string())?;
    let execution =
        execute_optimized_graph(&optimized.graph, &inputs).map_err(|error| error.to_string())?;
    let output_values: HashMap<String, Value> = execution
        .outputs
        .iter()
        .map(|(name, tensor)| {
            (
                name.clone(),
                json!({"shape": tensor.shape, "data": tensor.data}),
            )
        })
        .collect();
    print_json(json!({
        "seed": seed,
        "outputs": output_values,
        "execution": {
            "dispatch_count": execution.dispatch_count,
            "intermediate_allocations": execution.intermediate_allocations,
            "peak_live_bytes": execution.peak_live_bytes,
            "compiled_dispatch_count": compiled.dispatch_count,
            "fused_groups": compiled.fused_groups,
            "planned_intermediate_buffers": compiled.planned_intermediate_buffers
        },
        "optimization": {
            "constant_folds": optimized.folded_constants,
            "common_subexpressions": optimized.common_subexpressions,
            "identity_rewrites": optimized.identity_rewrites,
            "decisions": optimized.decisions,
            "fusion_decisions": compiled.decisions
        }
    }))
}

fn verify_command(arguments: &[String]) -> Result<(), String> {
    let seed = option_value(arguments, "--seed")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| "--seed must be an unsigned integer".to_owned())
        })
        .transpose()?
        .unwrap_or(48);
    let graphs = option_value(arguments, "--graphs")
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| "--graphs must be an unsigned integer".to_owned())
        })
        .transpose()?
        .unwrap_or(500);
    let report = tensor_rewrite_vm::verify::verify_seeded(seed, graphs)?;
    print_json(serde_json::to_value(report).map_err(|error| error.to_string())?)
}

fn graph_argument(arguments: &[String]) -> Result<&Path, String> {
    let path = arguments
        .first()
        .ok_or_else(|| "expected a project-local graph JSON path".to_owned())?;
    if path.starts_with('-') {
        return Err("expected a graph path before command options".into());
    }
    Ok(Path::new(path))
}

fn read_graph(path: &Path) -> Result<Graph, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("could not read graph '{}': {error}", path.display()))?;
    let graph: Graph = serde_json::from_str(&text)
        .map_err(|error| format!("invalid graph JSON '{}': {error}", path.display()))?;
    graph.infer().map_err(|error| error.to_string())?;
    Ok(graph)
}

fn option_value<'a>(arguments: &'a [String], name: &str) -> Option<&'a str> {
    arguments
        .windows(2)
        .find(|window| window[0] == name)
        .map(|window| window[1].as_str())
}

fn print_json(value: Value) -> Result<(), String> {
    let output = serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?;
    println!("{output}");
    Ok(())
}

fn usage() -> &'static str {
    "tensor-rewrite-vm compile <graph.json>\n\
     tensor-rewrite-vm run <graph.json> [--seed N]\n\
     tensor-rewrite-vm verify [--seed N] [--graphs N]"
}
