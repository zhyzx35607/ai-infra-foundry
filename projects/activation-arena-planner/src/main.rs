use activation_arena_planner::arena::{plan_best_fit, plan_no_reuse};
use activation_arena_planner::graph::{
    AliasGroupId, Graph, GraphError, Lifetime, Operation, Schedule, TensorId, TensorSpec, ViewAlias,
};
use activation_arena_planner::simulator;
use activation_arena_planner::{Allocation, ArenaPlan, PlacementRequest};
use std::collections::BTreeMap;
use std::env;
use std::process;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut arguments = env::args().skip(1);
    match arguments.next().as_deref() {
        Some("explain") => {
            if arguments.next().is_some() {
                return Err("usage: activation-arena-planner explain".to_owned());
            }
            explain()
        }
        Some("verify") => verify(parse_verify_options(arguments)?),
        Some("help" | "--help" | "-h") | None => {
            print_usage();
            Ok(())
        }
        Some(command) => Err(format!("unknown command {command:?}. Try --help.")),
    }
}

fn print_usage() {
    println!("activation-arena-planner explain");
    println!("activation-arena-planner verify [--seed N] [--graphs N]");
}

#[derive(Clone, Copy)]
struct VerifyOptions {
    seed: u64,
    graphs: usize,
}

fn parse_verify_options(
    mut arguments: impl Iterator<Item = String>,
) -> Result<VerifyOptions, String> {
    let mut options = VerifyOptions {
        seed: 1806,
        graphs: 2000,
    };
    while let Some(argument) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("missing value for {argument}"))?;
        match argument.as_str() {
            "--seed" => {
                options.seed = value
                    .parse()
                    .map_err(|_| format!("invalid seed {value:?}"))?;
            }
            "--graphs" => {
                options.graphs = value
                    .parse()
                    .map_err(|_| format!("invalid graph count {value:?}"))?;
            }
            _ => return Err(format!("unknown verify option {argument:?}")),
        }
    }
    if options.graphs == 0 {
        return Err("--graphs must be positive".to_owned());
    }
    Ok(options)
}

fn explain() -> Result<(), String> {
    let graph = example_graph()?;
    let schedule = graph.analyze().map_err(display_graph_error)?;
    let requests = placement_requests(&schedule);
    let plan = plan_best_fit(&requests).map_err(|error| format!("{error}"))?;
    let baseline = plan_no_reuse(&requests).map_err(|error| format!("{error}"))?;
    let simulation = simulator::simulate(&graph, &schedule, &plan)
        .map_err(|error| format!("simulator rejected plan: {error:?}"))?;
    let allocations = allocation_map(&plan);

    println!("Schedule");
    for (time, &operation_id) in schedule.order.iter().enumerate() {
        println!("  {time:>3}  {}", graph.operations[operation_id].name);
    }
    println!();
    println!("Arena summary");
    println!("  best-fit arena bytes       {}", plan.arena_bytes);
    println!("  no-reuse arena bytes       {}", baseline.arena_bytes);
    println!(
        "  peak-live lower bound      {}",
        schedule.peak_live_bytes().map_err(display_graph_error)?
    );
    println!(
        "  saved bytes                {}",
        baseline.arena_bytes.saturating_sub(plan.arena_bytes)
    );
    println!(
        "  fragmentation bytes       {}",
        plan.stats.fragmentation_bytes
    );
    println!(
        "  final free blocks          {}",
        plan.stats.final_free_block_count
    );
    println!(
        "  largest final free block   {}",
        plan.stats.largest_final_free_block
    );
    println!("  simulator poison events    {}", simulation.poison_events);
    println!();
    println!("Tensor placements");
    println!("  id  tensor       bytes  align  group  offset  lifetime    alias");
    for (tensor_id, tensor) in graph.tensors.iter().enumerate() {
        let group_id = schedule.tensor_groups[tensor_id];
        let group = &schedule.alias_groups[group_id];
        let allocation = allocations
            .get(&group_id)
            .ok_or_else(|| format!("missing allocation for group {group_id}"))?;
        let offset = tensor_offset(allocation, tensor_id, &graph)?;
        let alias = tensor
            .alias
            .map(|alias| format!("group {} +{}", alias.group, alias.offset))
            .unwrap_or_else(|| "-".to_owned());
        println!(
            "  {tensor_id:>2}  {:<11} {:>5}  {:>5}  {:>5}  {:>6}  {:>4}..={:<4}  {}",
            tensor.name,
            tensor.bytes,
            tensor.alignment,
            group_id,
            offset,
            schedule.tensor_lifetimes[tensor_id].start,
            schedule.tensor_lifetimes[tensor_id].end,
            alias,
        );
        if group.members.len() > 1 && tensor_id == group.members[0] {
            println!(
                "      alias group {:?} spans {} bytes and lifetime {}..={}",
                group.declared_id, group.size, group.lifetime.start, group.lifetime.end
            );
        }
    }
    Ok(())
}

fn example_graph() -> Result<Graph, String> {
    let mut base = TensorSpec::new("projected", 256, 32);
    base.alias = Some(ViewAlias {
        group: 7,
        offset: 0,
    });
    let mut view = TensorSpec::new("projected_tail", 128, 32);
    view.alias = Some(ViewAlias {
        group: 7,
        offset: 128,
    });
    let mut output = TensorSpec::new("result", 64, 16);
    output.retained = true;

    Graph::new(
        vec![
            TensorSpec::new("input", 128, 32),
            base,
            view,
            TensorSpec::new("mixed", 192, 32),
            TensorSpec::new("normalized", 96, 32),
            output,
        ],
        vec![
            Operation::new("projection", vec![0], vec![1]),
            Operation::new("make_view", vec![1], vec![2]),
            Operation::new("mix_residual", vec![1, 2, 0], vec![3]),
            Operation::new("normalize", vec![3], vec![4]),
            Operation::new("write_result", vec![4], vec![5]),
        ],
    )
    .map_err(display_graph_error)
}

fn verify(options: VerifyOptions) -> Result<(), String> {
    verify_invalid_graphs()?;
    let mut random = Random::new(options.seed);
    let mut total_arena = 0_u64;
    let mut total_baseline = 0_u64;
    let mut total_peak_live = 0_u64;
    let mut operation_count = 0_usize;
    let mut alias_groups = 0_usize;
    let mut poison_events = 0_usize;

    for graph_index in 0..options.graphs {
        let graph = random_graph(&mut random, graph_index)?;
        let schedule = graph.analyze().map_err(display_graph_error)?;
        let requests = placement_requests(&schedule);
        let plan = plan_best_fit(&requests).map_err(|error| format!("{error}"))?;
        let baseline = plan_no_reuse(&requests).map_err(|error| format!("{error}"))?;

        assert_no_live_overlap(&plan)?;
        assert_alias_semantics(&graph, &schedule, &plan)?;
        let simulation = simulator::simulate(&graph, &schedule, &plan)
            .map_err(|error| format!("graph {graph_index}: simulator rejected plan: {error:?}"))?;
        if simulation.operations_simulated != graph.operations.len() {
            return Err(format!(
                "graph {graph_index}: simulated {} operations, expected {}",
                simulation.operations_simulated,
                graph.operations.len()
            ));
        }

        total_arena = total_arena
            .checked_add(plan.arena_bytes)
            .ok_or_else(|| "aggregate arena size overflow".to_owned())?;
        total_baseline = total_baseline
            .checked_add(baseline.arena_bytes)
            .ok_or_else(|| "aggregate baseline size overflow".to_owned())?;
        total_peak_live = total_peak_live
            .checked_add(schedule.peak_live_bytes().map_err(display_graph_error)?)
            .ok_or_else(|| "aggregate peak-live size overflow".to_owned())?;
        operation_count += graph.operations.len();
        alias_groups += schedule
            .alias_groups
            .iter()
            .filter(|group| group.declared_id.is_some())
            .count();
        poison_events += simulation.poison_events;
    }

    if total_arena >= total_baseline {
        return Err(format!(
            "best-fit plan did not beat no-reuse allocation: {total_arena} >= {total_baseline} bytes"
        ));
    }
    let saved = total_baseline - total_arena;
    let savings_percent = (saved as f64 / total_baseline as f64) * 100.0;
    println!(
        "Verified {} deterministic DAGs with seed {}",
        options.graphs, options.seed
    );
    println!("  operations simulated       {operation_count}");
    println!("  explicit alias groups      {alias_groups}");
    println!("  poisoned releases          {poison_events}");
    println!("  aggregate peak-live bound  {total_peak_live} bytes");
    println!("  best-fit arena             {total_arena} bytes");
    println!("  no-reuse arena             {total_baseline} bytes");
    println!("  measured savings           {saved} bytes ({savings_percent:.1}%)");
    println!("  invalid DAG rejection      passed");
    println!("  live placement overlaps    zero");
    println!("  alias offset preservation  passed");
    Ok(())
}

fn verify_invalid_graphs() -> Result<(), String> {
    let missing_tensor = Graph::new(
        vec![TensorSpec::new("only", 8, 8)],
        vec![Operation::new("bad_reference", vec![1], vec![0])],
    );
    if missing_tensor.is_ok() {
        return Err("graph validator accepted a missing tensor reference".to_owned());
    }

    let cycle = Graph::new(
        vec![
            TensorSpec::new("left", 8, 8),
            TensorSpec::new("right", 8, 8),
        ],
        vec![
            Operation::new("left_from_right", vec![1], vec![0]),
            Operation::new("right_from_left", vec![0], vec![1]),
        ],
    );
    if cycle.is_ok() {
        return Err("graph validator accepted a dependency cycle".to_owned());
    }
    Ok(())
}

fn random_graph(random: &mut Random, graph_index: usize) -> Result<Graph, String> {
    let operation_count = 10 + random.below(11) as usize;
    let mut specs = vec![random_spec("input_0", random)];
    let mut operations = Vec::with_capacity(operation_count);
    let mut latest_tensor = 0;
    let mut next_alias_group = 10_000 + graph_index * 32;

    for operation_index in 0..operation_count {
        let output_id = specs.len();
        let parent_id = latest_tensor;
        let create_view = operation_index % 5 == 3 && specs[parent_id].bytes >= 64;
        let mut inputs = vec![parent_id];
        let output_spec = if create_view {
            let group = if let Some(alias) = specs[parent_id].alias {
                alias.group
            } else {
                let group = next_alias_group;
                next_alias_group += 1;
                specs[parent_id].alias = Some(ViewAlias { group, offset: 0 });
                group
            };
            let mut view = TensorSpec::new(
                format!("tensor_{output_id}"),
                (specs[parent_id].bytes / 2).max(32),
                8,
            );
            view.alias = Some(ViewAlias { group, offset: 0 });
            view
        } else {
            if operation_index > 2 && random.below(3) == 0 {
                let earlier = random.below(output_id as u64) as usize;
                if earlier != parent_id {
                    inputs.push(earlier);
                }
            }
            random_spec(&format!("tensor_{output_id}"), random)
        };
        specs.push(output_spec);
        operations.push(Operation::new(
            format!("op_{operation_index}"),
            inputs,
            vec![output_id],
        ));
        latest_tensor = output_id;
    }

    if let Some(output) = specs.last_mut() {
        output.retained = true;
    }
    Graph::new(specs, operations).map_err(display_graph_error)
}

fn random_spec(name: &str, random: &mut Random) -> TensorSpec {
    let units = 1 + random.below(16);
    let alignment = 8_u64 << random.below(3);
    let bytes = units * 64;
    TensorSpec::new(name, bytes, alignment)
}

fn placement_requests(schedule: &Schedule) -> Vec<PlacementRequest> {
    schedule
        .alias_groups
        .iter()
        .map(|group| PlacementRequest {
            id: group.id,
            size: group.size,
            alignment: group.alignment,
            lifetime: group.lifetime,
        })
        .collect()
}

fn allocation_map(plan: &ArenaPlan) -> BTreeMap<usize, Allocation> {
    plan.allocations
        .iter()
        .map(|allocation| (allocation.id, *allocation))
        .collect()
}

fn tensor_offset(
    allocation: &Allocation,
    tensor_id: TensorId,
    graph: &Graph,
) -> Result<u64, String> {
    let relative_offset = graph.tensors[tensor_id]
        .alias
        .map_or(0, |alias| alias.offset);
    allocation
        .view_offset(relative_offset)
        .map_err(|error| format!("tensor {tensor_id} offset overflow: {error}"))
}

fn assert_no_live_overlap(plan: &ArenaPlan) -> Result<(), String> {
    for (index, left) in plan.allocations.iter().enumerate() {
        for right in &plan.allocations[index + 1..] {
            if !lifetimes_overlap(left.lifetime, right.lifetime)
                || left.size == 0
                || right.size == 0
            {
                continue;
            }
            let left_end = left
                .offset
                .checked_add(left.size)
                .ok_or_else(|| "allocation end overflow".to_owned())?;
            let right_end = right
                .offset
                .checked_add(right.size)
                .ok_or_else(|| "allocation end overflow".to_owned())?;
            if left.offset < right_end && right.offset < left_end {
                return Err(format!(
                    "simultaneously live groups {} and {} overlap",
                    left.id, right.id
                ));
            }
        }
    }
    Ok(())
}

fn assert_alias_semantics(
    graph: &Graph,
    schedule: &Schedule,
    plan: &ArenaPlan,
) -> Result<(), String> {
    let allocations = allocation_map(plan);
    let mut declared_bases = BTreeMap::<AliasGroupId, u64>::new();
    for (tensor_id, tensor) in graph.tensors.iter().enumerate() {
        let group_id = schedule.tensor_groups[tensor_id];
        let allocation = allocations
            .get(&group_id)
            .ok_or_else(|| format!("missing allocation for tensor group {group_id}"))?;
        let tensor_offset = tensor_offset(allocation, tensor_id, graph)?;
        if let Some(alias) = tensor.alias {
            let base = tensor_offset
                .checked_sub(alias.offset)
                .ok_or_else(|| format!("alias base underflow for tensor {tensor_id}"))?;
            if let Some(existing_base) = declared_bases.insert(alias.group, base) {
                if existing_base != base {
                    return Err(format!(
                        "alias group {} has inconsistent placement bases",
                        alias.group
                    ));
                }
            }
            if schedule.alias_groups[group_id].declared_id != Some(alias.group) {
                return Err(format!(
                    "tensor {tensor_id} maps to the wrong declared alias group"
                ));
            }
        }
    }
    Ok(())
}

fn lifetimes_overlap(left: Lifetime, right: Lifetime) -> bool {
    left.start <= right.end && right.start <= left.end
}

fn display_graph_error(error: GraphError) -> String {
    error.to_string()
}

struct Random {
    state: u64,
}

impl Random {
    fn new(seed: u64) -> Self {
        let state = if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        };
        Self { state }
    }

    fn next(&mut self) -> u64 {
        let mut value = self.state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.state = value;
        value
    }

    fn below(&mut self, upper_bound: u64) -> u64 {
        self.next() % upper_bound
    }
}
