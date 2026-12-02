use attention_cost_model::{estimate, Workload};
fn workload(qh:u64,kh:u64)->Workload { Workload { batch:1,sequence:2,query_heads:qh,kv_heads:kh,head_dim:2,element_bytes:2,kv_element_bytes:2,tile_q:1,tile_k:1,memory_budget_bytes:None } }
#[test] fn dense_and_gqa_exact_counts_and_budget() {
    let d=estimate(&workload(2,2)).unwrap();
    assert_eq!(d.attention_flops,64); assert_eq!(d.kv_cache_bytes,32); assert_eq!(d.qkv_activation_bytes,48); assert_eq!(d.score_intermediate_bytes,16); assert_eq!(d.lower_bound_traffic_bytes,48); assert_eq!(d.tiled_traffic_bytes,Some(48));
    let mut g=workload(4,1); g.memory_budget_bytes=Some(1); let r=estimate(&g).unwrap();
    assert_eq!(r.attention_flops,128); assert_eq!(r.kv_cache_bytes,32); assert!(!r.feasible); assert_eq!(r.diagnostics.len(),1);
}
