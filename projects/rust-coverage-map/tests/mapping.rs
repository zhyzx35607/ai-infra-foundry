use rust_coverage_map::{map_export, normalize_path, parse_export};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn maps_regions_and_reports_missing_sources_deterministically() {
    let export = json!({"data":[{"files":[
        {"filename":"./src/../src/lib.rs","regions":[[1,1,3,2,4,false],[5,1,7,2,0,false],[8,1,8,2,0,true]],"expansions":[{}]},
        {"filename":"build/generated.rs","regions":[[2,1,2,4,0,false]]},
        {"filename":"src/missing.rs","regions":[[1,1,1,2,1,false]]}
    ]}]});
    let mut sources = BTreeMap::new();
    sources.insert("src/lib.rs".into(), "pub fn active() {\n    println!();\n}\n\npub fn inactive() {\n    unreachable!();\n}\n".into());
    let report = map_export(&export, &sources);
    assert_eq!(report.files[0].path, "src/lib.rs");
    assert_eq!((report.files[0].lines, report.files[0].covered_lines, report.files[0].uncovered_lines, report.files[0].skipped_lines), (7, 1, 1, 0));
    assert_eq!(report.regions.iter().map(|region| region.status.as_str()).collect::<Vec<_>>(), ["unmapped", "covered", "uncovered", "skipped", "unmapped"]);
    assert!(report.regions.iter().any(|region| region.generated));
    assert!(report.regions.iter().any(|region| region.macro_expansion));
    assert!(report.diagnostics.iter().any(|diagnostic| diagnostic.code == "unmapped_region"));
    let mut first = Vec::new();
    let mut second = Vec::new();
    report.write_json(&mut first).unwrap();
    report.write_json(&mut second).unwrap();
    assert_eq!(first, second);
}

#[test]
fn parser_is_bounded_and_normalization_is_stable() {
    assert_eq!(normalize_path("a\\b\\..\\c.rs"), "a/c.rs");
    assert_eq!(parse_export(&b"{\"data\":[]}"[..], 32).unwrap()["data"].as_array().unwrap().len(), 0);
    assert_eq!(parse_export(&b"{\"data\":[]}"[..], 4).unwrap_err().code, "input_limit");
}

#[test]
fn rejects_malformed_regions_without_counting_unmapped_lines() {
    let export = json!({"data":[{"files":[
        {"filename":"src/lib.rs","regions":[["bad",1,1,2,1,false],[1,1,1,2,1,false]]},
        {"filename":"src/absent.rs","regions":[[1,1,1,2,1,false]]}
    ]}]});
    let sources = BTreeMap::from([("src/lib.rs".into(), "fn present() {}\n".into())]);
    let report = map_export(&export, &sources);
    assert_eq!(report.regions.len(), 2);
    assert_eq!(report.regions[0].status, "unmapped");
    assert_eq!(report.files[0].covered_lines, 1);
    assert_eq!(report.files[0].unmapped_lines, 0);
    assert!(report.diagnostics.iter().any(|diagnostic| diagnostic.code == "invalid_region"));
}
