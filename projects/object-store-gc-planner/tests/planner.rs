use object_store_gc_planner::{
    parse_index, parse_manifest, parse_plan, plan, validate, MAX_INDEX_BYTES, MAX_MANIFEST_BYTES,
};
use serde_json::{json, Value};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}

fn run_plan(manifest: &str, index: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_object-store-gc-planner"))
        .arg("plan")
        .arg(fixture(manifest))
        .arg(fixture(index))
        .output()
        .expect("run plan CLI")
}

fn parse_cli_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("CLI emits JSON")
}

struct TempPlan(PathBuf);

impl TempPlan {
    fn new(contents: &[u8]) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".test-plan-{}-{id}.json", std::process::id()));
        std::fs::write(&path, contents).expect("write temporary plan inside project directory");
        Self(path)
    }
}

impl Drop for TempPlan {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn cycles_shared_descendants_and_generation_protection() {
    let manifest = parse_manifest(Cursor::new(
        br#"{"roots":["r1","r2"],"snapshot_generation":10,"grace_generations":2}"#,
    ))
    .unwrap();
    let input = b"{\"id\":\"r1\",\"bytes\":1,\"generation\":1,\"references\":[\"shared\"]}\n{\"id\":\"r2\",\"bytes\":2,\"generation\":1,\"references\":[\"shared\"]}\n{\"id\":\"shared\",\"bytes\":3,\"generation\":1,\"references\":[\"r1\"]}\n{\"id\":\"old\",\"bytes\":4,\"generation\":2}\n{\"id\":\"new\",\"bytes\":5,\"generation\":9}\n";
    let (records, malformed) = parse_index(Cursor::new(input)).unwrap();
    let report = plan(&manifest, &records, malformed);
    assert_eq!(report.reachable_bytes, 6);
    assert_eq!(report.reclaim_candidates, ["old"]);
    assert_eq!(report.protected_objects, ["new"]);
    assert_eq!(report.cycles, [vec!["r1", "shared"]]);
}

#[test]
fn dangling_and_malformed_records_fail_closed() {
    let manifest = parse_manifest(Cursor::new(
        br#"{"roots":["root"],"snapshot_generation":100,"grace_generations":0}"#,
    ))
    .unwrap();
    let input = b"{\"id\":\"root\",\"bytes\":1,\"generation\":1,\"references\":[\"missing\"]}\n{bad json}\n{\"id\":\"unreachable\",\"bytes\":2,\"generation\":1}\n";
    let (records, malformed) = parse_index(Cursor::new(input)).unwrap();
    let report = plan(&manifest, &records, malformed);
    assert_eq!(report.reclaim_candidates.len(), 0);
    assert_eq!(report.protected_objects, ["unreachable"]);
    assert_eq!(report.dangling_references, ["root->missing"]);
    assert_eq!(report.malformed_records.len(), 1);
}

#[test]
fn bounded_manifest_is_rejected() {
    let oversized = vec![b' '; MAX_MANIFEST_BYTES + 1];
    assert!(parse_manifest(Cursor::new(oversized))
        .unwrap_err()
        .contains("exceeds"));
}

#[test]
fn bounded_index_includes_blank_lines_and_reports_unreachable_cycles() {
    let oversized = vec![b'\n'; MAX_INDEX_BYTES + 1];
    assert!(parse_index(Cursor::new(oversized))
        .unwrap_err()
        .contains("exceeds"));

    let manifest = parse_manifest(Cursor::new(
        br#"{"roots":[],"snapshot_generation":10,"grace_generations":0}"#,
    ))
    .unwrap();
    let input = b"{\"id\":\"a\",\"bytes\":1,\"generation\":1,\"references\":[\"b\"]}\n{\"id\":\"b\",\"bytes\":1,\"generation\":1,\"references\":[\"a\"]}\n";
    let (records, malformed) = parse_index(Cursor::new(input)).unwrap();
    let report = plan(&manifest, &records, malformed);

    assert_eq!(report.unreachable, ["a", "b"]);
    assert_eq!(report.cycles, [vec!["a", "b"]]);
    assert_eq!(report.reclaim_candidate_bytes, 2);
}

#[test]
fn byte_totals_remain_exact_above_u64_and_duplicate_phase_entries_fail_validation() {
    let manifest = parse_manifest(Cursor::new(
        br#"{"roots":[],"snapshot_generation":10,"grace_generations":0}"#,
    ))
    .unwrap();
    let input = format!(
        "{{\"id\":\"one\",\"bytes\":{},\"generation\":1}}\n{{\"id\":\"two\",\"bytes\":{},\"generation\":1}}\n",
        u64::MAX,
        u64::MAX
    );
    let (records, malformed) = parse_index(Cursor::new(input)).unwrap();
    let mut report = plan(&manifest, &records, malformed);
    assert_eq!(report.reclaim_candidate_bytes, u128::from(u64::MAX) * 2);

    report
        .deletion_phase_two
        .push(report.deletion_phase_two[0].clone());
    assert!(parse_plan(Cursor::new(serde_json::to_vec(&report).unwrap())).is_err());
    let validation = validate(&report, &manifest, &records, &[]);
    assert!(!validation.valid);
    assert_eq!(validation.safe_to_delete, Vec::<String>::new());
    assert_eq!(validation.reclaimed_bytes, 0);
    assert_eq!(validation.rejected, ["one", "two"]);
}

#[test]
fn leases_expire_and_plans_carry_generations_and_bytes() {
    let manifest = parse_manifest(Cursor::new(br#"{"roots":["root"],"leases":[{"root":"leased","expires_generation":10}],"snapshot_generation":10,"grace_generations":2}"#)).unwrap();
    let input = b"{\"id\":\"root\",\"bytes\":1,\"generation\":1}\n{\"id\":\"leased\",\"bytes\":2,\"generation\":1}\n{\"id\":\"old\",\"bytes\":7,\"generation\":1}\n";
    let (records, malformed) = parse_index(Cursor::new(input)).unwrap();
    let report = plan(&manifest, &records, malformed);
    assert_eq!(report.reachable, ["leased", "root"]);
    assert_eq!(report.reclaim_candidate_bytes, 7);
    assert_eq!(report.deletion_phase_one[0].expected_generation, 1);
    assert_eq!(report.deletion_phase_two, report.deletion_phase_one);
    assert!(validate(&report, &manifest, &records, &[]).valid);
}

#[test]
fn changed_generation_rejects_stale_plan() {
    let manifest = parse_manifest(Cursor::new(
        br#"{"roots":[],"snapshot_generation":10,"grace_generations":0}"#,
    ))
    .unwrap();
    let (before, malformed) = parse_index(Cursor::new(
        b"{\"id\":\"old\",\"bytes\":7,\"generation\":1}\n",
    ))
    .unwrap();
    let report = plan(&manifest, &before, malformed);
    let (after, malformed) = parse_index(Cursor::new(
        b"{\"id\":\"old\",\"bytes\":7,\"generation\":2}\n",
    ))
    .unwrap();
    let validation = validate(&report, &manifest, &after, &malformed);
    assert!(!validation.valid);
    assert_eq!(validation.rejected, ["old"]);
    assert_eq!(validation.reclaimed_bytes, 0);
}

#[test]
fn cli_plan_is_repeatable_and_keeps_a_leased_root_live() {
    let first = run_plan("manifest-leased.json", "objects-leased.jsonl");
    let second = run_plan("manifest-leased.json", "objects-leased.jsonl");
    assert!(first.status.success());
    assert!(second.status.success());
    assert_eq!(first.stdout, second.stdout);

    let report = parse_cli_json(&first);
    assert_eq!(
        report["reachable"],
        json!(["cycle-a", "leased-root", "root", "shared"])
    );
    assert_eq!(report["reclaim_candidates"], json!(["old-garbage"]));
    assert_eq!(report["protected_objects"], json!(["recent-garbage"]));
    assert_eq!(report["reclaim_candidate_bytes"], json!(40));
    assert_eq!(
        report["deletion_phase_two"],
        json!([{"id": "old-garbage", "expected_generation": 2, "bytes": 40}])
    );
}

#[test]
fn cli_dangling_reference_protects_all_unreachable_objects() {
    let output = run_plan("manifest.json", "objects-dangling.jsonl");
    let report = parse_cli_json(&output);

    assert_eq!(
        report["dangling_references"],
        json!(["root->missing-child"])
    );
    assert_eq!(report["reclaim_candidates"], json!([]));
    assert_eq!(report["protected_objects"], json!(["unreachable"]));
}

#[test]
fn cli_validation_rejects_an_object_whose_generation_changed() {
    let planned = run_plan("manifest.json", "objects.jsonl");
    let _ = parse_cli_json(&planned);
    let plan_file = TempPlan::new(&planned.stdout);
    let output = Command::new(env!("CARGO_BIN_EXE_object-store-gc-planner"))
        .arg("validate")
        .arg(&plan_file.0)
        .arg(fixture("manifest.json"))
        .arg(fixture("objects-generation-changed.jsonl"))
        .output()
        .expect("run validation CLI");
    let validation = parse_cli_json(&output);

    assert_eq!(validation["valid"], json!(false));
    assert_eq!(validation["safe_to_delete"], json!([]));
    assert_eq!(validation["rejected"], json!(["old-garbage"]));
    assert_eq!(validation["reclaimed_bytes"], json!(0));
}
