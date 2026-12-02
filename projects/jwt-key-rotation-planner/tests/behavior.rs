use jwt_key_rotation_planner::{FindingKind, RotationPlan};
use std::{fs, path::Path};

fn analyze_fixture(name: &str) -> jwt_key_rotation_planner::Analysis {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    let json = fs::read_to_string(path).unwrap();
    let plan: RotationPlan = serde_json::from_str(&json).unwrap();
    plan.analyze().unwrap()
}

#[test]
fn fixture_intervals_match_rotation_scenarios() {
    let safe = analyze_fixture("safe-overlap.json");
    assert!(safe.findings.is_empty());
    assert!(safe.safe);

    let premature = analyze_fixture("premature-retirement.json");
    let finding = premature
        .findings
        .iter()
        .find(|f| f.kind == FindingKind::PrematureRetirement)
        .unwrap();
    assert_eq!((finding.start, finding.end), (10_000, 12_630));

    let stale = analyze_fixture("stale-verifier.json");
    let finding = stale
        .findings
        .iter()
        .find(|f| f.kind == FindingKind::StaleKeyTrust)
        .unwrap();
    assert_eq!((finding.start, finding.end), (10_630, 11_800));
}
