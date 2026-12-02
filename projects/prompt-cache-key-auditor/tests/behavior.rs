use prompt_cache_key_auditor::{analyze, Policy};

fn fixture(name: &str) -> Policy {
    serde_json::from_str(&std::fs::read_to_string(format!("fixtures/{name}.json")).unwrap()).unwrap()
}

#[test]
fn fixtures_distinguish_safe_and_omitted_identity_dimensions() {
    let safe = analyze(&fixture("safe"));
    assert!(safe.policy_valid);
    assert!(safe.findings.is_empty());

    for (name, field) in [("tenant-collision", "tenant"), ("model-collision", "model")] {
        let analysis = analyze(&fixture(name));
        let finding = analysis.findings.iter().find(|finding| finding.code == "omitted_dimension" && finding.field.as_deref() == Some(field)).unwrap();
        let pair = finding.counterexample.as_ref().unwrap();
        assert_eq!(pair.left_key, pair.right_key);
        assert_eq!(pair.differing_fields, [field]);
    }
}

#[test]
fn reports_lossy_normalization_and_ambiguous_concatenation() {
    let mut policy: Policy = serde_json::from_value(serde_json::json!({
        "version": 1,
        "fields": [
            {"name":"tenant","dimension":"tenant"},
            {"name":"prompt","dimension":"prompt","normalization":[{"op":"lowercase"}]}
        ],
        "key":{"encoding":"json","components":["tenant","prompt"]}
    })).unwrap();
    let analysis = analyze(&policy);
    let normalization = analysis.findings.iter().find(|f| f.code == "lossy_normalization").unwrap();
    let pair = normalization.counterexample.as_ref().unwrap();
    assert_eq!(pair.left_key, pair.right_key);
    policy.key.encoding = prompt_cache_key_auditor::Encoding::Delimited;
    let mut second = policy.clone();
    second.fields[1].normalization.clear();
    let finding = analyze(&second).findings.into_iter().find(|f| f.code == "ambiguous_concatenation").unwrap();
    let pair = finding.counterexample.unwrap();
    assert_eq!(pair.left_key, pair.right_key);
}
