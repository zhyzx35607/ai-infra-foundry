use rust_build_impact_planner::{ChangeSet, Graph};
use std::collections::{BTreeMap, BTreeSet};

fn graph() -> Graph { Graph::from_metadata(include_str!("../fixtures/graph.json"), 10_000).unwrap() }
#[test]
fn transitive_source_feature_toolchain_and_json_are_stable() {
    let g=graph();
    let mut source=ChangeSet::default(); source.sources.insert("b/src/lib.rs".into());
    let plan=g.plan(&source);
    assert_eq!(plan.conservative.iter().map(|t|t.package.as_str()).collect::<Vec<_>>(), vec!["a","b"]);
    assert_eq!(plan.fingerprint_aware.len(), 1);
    let json=serde_json::to_string(&plan).unwrap(); assert_eq!(json,serde_json::to_string(&g.plan(&source)).unwrap());
    let mut feature=ChangeSet::default(); feature.features.insert("b 1".into(),BTreeSet::from(["serde".into()]));
    assert_eq!(g.plan(&feature).conservative.len(),2);
    let toolchain=ChangeSet {compiler_version:Some("rustc 1.81".into()),..ChangeSet::default()};
    assert_eq!(g.plan(&toolchain).conservative.len(),2);
    let _unused:BTreeMap<String,BTreeSet<String>>=BTreeMap::new();
}
