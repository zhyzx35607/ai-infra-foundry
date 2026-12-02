use object_store_gc_planner::{parse_index, parse_manifest, plan, MAX_MANIFEST_BYTES};
use std::io::Cursor;

#[test]
fn cycles_shared_descendants_and_generation_protection() {
    let manifest = parse_manifest(Cursor::new(br#"{"roots":["r1","r2"],"snapshot_generation":10,"grace_generations":2}"#)).unwrap();
    let input = b"{\"id\":\"r1\",\"bytes\":1,\"generation\":1,\"references\":[\"shared\"]}\n{\"id\":\"r2\",\"bytes\":2,\"generation\":1,\"references\":[\"shared\"]}\n{\"id\":\"shared\",\"bytes\":3,\"generation\":1,\"references\":[\"r1\"]}\n{\"id\":\"old\",\"bytes\":4,\"generation\":2}\n{\"id\":\"new\",\"bytes\":5,\"generation\":9}\n";
    let (records, malformed) = parse_index(Cursor::new(input)).unwrap();
    let report = plan(&manifest, &records, malformed);
    assert_eq!(report.reachable_bytes, 6);
    assert_eq!(report.reclaim_candidates, ["old"]);
    assert_eq!(report.protected_objects, ["new"]);
}

#[test]
fn dangling_and_malformed_records_fail_closed() {
    let manifest = parse_manifest(Cursor::new(br#"{"roots":["root"],"snapshot_generation":100,"grace_generations":0}"#)).unwrap();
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
    assert!(parse_manifest(Cursor::new(oversized)).unwrap_err().contains("exceeds"));
}
