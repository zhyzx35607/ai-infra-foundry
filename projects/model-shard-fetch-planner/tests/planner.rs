use model_shard_fetch_planner::{parse_manifest, plan, reconcile, InventoryStatus, PlannerState};
use std::fs;

const MANIFEST: &str = include_str!("../fixtures/synthetic.json");

#[test]
fn reconciles_and_emits_reproducible_budgeted_plan() {
    let manifest = parse_manifest(MANIFEST.as_bytes()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("corrupt-b.bin"), b"xxxx").unwrap();
    let inventory = reconcile(&manifest, temp.path()).unwrap();
    assert_eq!(inventory[0].status, InventoryStatus::Missing);
    assert_eq!(inventory[1].status, InventoryStatus::DigestMismatch);
    let state = PlannerState {
        completed: Default::default(),
        unavailable_mirrors: ["https://a.example/a".into()].into_iter().collect(),
    };
    let first = plan(&manifest, &inventory, 8, 2, state.clone()).unwrap();
    let second = plan(&manifest, &inventory, 8, 2, state).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        first
            .tasks
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        ["missing-a", "corrupt-b"]
    );
    assert_eq!(first.tasks.iter().map(|task| task.size).sum::<u64>(), 8);
    assert_eq!(first.tasks[0].mirrors, ["https://b.example/a"]);
    assert_eq!(first.deferred, ["missing-c"]);
}

#[test]
fn rejects_traversal_and_malformed_version() {
    let mut value: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    value["shards"][0]["path"] = "../outside".into();
    assert!(parse_manifest(value.to_string().as_bytes()).is_err());
    value["shards"][0]["path"] = "safe.bin".into();
    value["version"] = 2.into();
    assert!(parse_manifest(value.to_string().as_bytes()).is_err());
}
