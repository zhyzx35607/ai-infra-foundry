use tensor_parallel_planner::Request;

fn request(json: &str) -> Request { serde_json::from_str(json).unwrap() }
const BASE: &str = r#"{"layer":{"name":"decoder","hidden_size":4096,"intermediate_size":11008,"attention_heads":32,"batch_tokens":16,"layer_count":32,"parameter_bytes":2,"activation_bytes":2},"topology":{"devices_per_node":8,"node_count":2,"intra_node_bandwidth_bytes_per_s":3000000000000,"inter_node_bandwidth_bytes_per_s":400000000000,"intra_node_latency_ns":1000,"inter_node_latency_ns":8000,"memory_per_device_bytes":80000000000,"temporary_buffer_fraction":0.25},"candidate_degrees":[1,2,4,8,16]}"#;

#[test]
fn per_rank_memory_conserves_parameters_and_collectives_scale() {
    let plan = request(BASE).plan().unwrap();
    let d1 = plan.ranked_candidates.iter().find(|c| c.degree == 1).unwrap();
    let d8 = plan.ranked_candidates.iter().find(|c| c.degree == 8).unwrap();
    let full_parameters = 32u64 * (4 * 4096 * 4096 + 3 * 4096 * 11008);
    assert_eq!(d1.per_rank_parameters, full_parameters);
    assert_eq!(d8.per_rank_parameters * 8, full_parameters);
    assert!(d8.all_reduce_bytes_per_rank > 0);
    assert!(d8.gather_bytes_per_rank > 0);
    assert!(plan.selected_degree.is_some());
}

#[test]
fn cross_node_cost_and_deterministic_json_are_exposed() {
    let req = request(BASE);
    let first = serde_json::to_string(&req.plan().unwrap()).unwrap();
    let second = serde_json::to_string(&req.plan().unwrap()).unwrap();
    assert_eq!(first, second);
    let plan = req.plan().unwrap();
    let local = plan.ranked_candidates.iter().find(|c| c.degree == 8).unwrap();
    let multi = plan.ranked_candidates.iter().find(|c| c.degree == 16).unwrap();
    assert_eq!(local.nodes_used, 1);
    assert_eq!(multi.nodes_used, 2);
    assert!(multi.collective_latency_ns > local.collective_latency_ns);
}

#[test]
fn invalid_divisibility_and_memory_are_explained() {
    let bad_degree = BASE.replace("\"candidate_degrees\":[1,2,4,8,16]", "\"candidate_degrees\":[3]");
    let plan = request(&bad_degree).plan().unwrap();
    assert!(plan.ranked_candidates[0].rejection_reasons[0].contains("attention heads"));
    let low_memory = BASE.replace("80000000000", "100");
    let plan = request(&low_memory).plan().unwrap();
    assert_eq!(plan.selected_degree, None);
    assert!(plan.ranked_candidates.iter().all(|c| c.rejection_reasons.iter().any(|r| r.contains("device limit"))));
    let invalid = BASE.replace("\"attention_heads\":32", "\"attention_heads\":0");
    assert!(request(&invalid).plan().unwrap_err().contains("attention_heads"));
}
