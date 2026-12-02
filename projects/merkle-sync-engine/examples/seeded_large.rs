use merkle_sync_engine::{build_manifest, compare, Record};
use std::time::Instant;

fn main() {
    let count = std::env::args()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(250_000usize);
    let records: Vec<_> = (0..count)
        .map(|i| Record {
            key: format!("artifact/{i:012}"),
            value: serde_json::json!({"size":i,"digest":format!("{:064x}",i)}),
        })
        .collect();
    let start = Instant::now();
    let base = build_manifest(records.clone(), 16).expect("base manifest");
    let build_elapsed = start.elapsed();
    let unchanged = compare(&base, &base).expect("unchanged comparison");
    assert!(unchanged.operations.is_empty());
    let mut changed = records;
    let index = count / 2;
    changed[index].value["size"] = serde_json::json!(u64::MAX);
    let target = build_manifest(changed, 16).expect("changed manifest");
    let plan = compare(&base, &target).expect("changed comparison");
    assert_eq!(plan.operations.len(), 1);
    assert!(plan.subtree_requests.len() < count);
    println!("seed=279 records={count} fanout=16 build_ms={} changed_ops={} subtree_requests={} leaf_count={count}",build_elapsed.as_millis(),plan.operations.len(),plan.subtree_requests.len());
}
