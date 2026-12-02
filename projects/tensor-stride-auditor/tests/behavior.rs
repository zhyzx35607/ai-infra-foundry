use tensor_stride_auditor::analyze_json;

#[test]
fn classifies_layouts_and_aliases() {
    let clean = br#"{"tensors":[{"name":"x","storage":{"id":"s","bytes":24},"view":{"offset":0,"shape":[2,3],"strides":[12,4],"element_bits":32,"writable":true}}]}"#;
    assert!(analyze_json(clean).unwrap().valid);
    let alias = br#"{"tensors":[{"name":"a","storage":{"id":"s","bytes":16},"view":{"offset":0,"shape":[4],"strides":[4],"element_bits":32,"writable":true}},{"name":"b","storage":{"id":"s","bytes":16},"view":{"offset":8,"shape":[2],"strides":[4],"element_bits":32,"writable":true}}]}"#;
    let report = analyze_json(alias).unwrap();
    assert_eq!(report.findings[0].kind, "writable_alias_conflict");
    assert_eq!(report.findings[0].witness.as_ref().unwrap().byte, 8);
}

#[test]
fn checks_negative_strides_bounds_and_zero_stride_writes() {
    let input = br#"{"tensors":[{"name":"reverse","storage":{"id":"s","bytes":16},"view":{"offset":12,"shape":[4],"strides":[-4],"element_bits":32,"writable":false}},{"name":"bad","storage":{"id":"s","bytes":16},"view":{"offset":0,"shape":[4],"strides":[0],"element_bits":32,"writable":true}}]}"#;
    let r = analyze_json(input).unwrap();
    assert!(r.findings.iter().any(|f| f.kind == "overlapping_writable_view"));
    assert!(r.findings.iter().any(|f| f.kind == "writable_alias_conflict"));
}

#[test]
fn rejects_unbounded_or_invalid_json() {
    assert!(analyze_json(br#"{"tensors":[],"extra":true}"#).is_err());
    assert!(analyze_json(b"not json").is_err());
}
