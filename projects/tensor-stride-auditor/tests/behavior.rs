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
    assert!(r
        .findings
        .iter()
        .any(|f| f.kind == "overlapping_writable_view"));
    assert!(r
        .findings
        .iter()
        .any(|f| f.kind == "writable_alias_conflict"));

    let invalid_stride = br#"{"tensors":[{"name":"unaligned","storage":{"id":"s","bytes":16},"view":{"offset":0,"shape":[2],"strides":[2],"element_bits":32,"writable":false}}]}"#;
    let r = analyze_json(invalid_stride).unwrap();
    assert!(r.findings.iter().any(|f| f.kind == "invalid_stride"));

    let invalid_offset = br#"{"tensors":[{"name":"misaligned","storage":{"id":"s","bytes":16},"view":{"offset":2,"shape":[1],"strides":[4],"element_bits":32,"writable":false}}]}"#;
    let r = analyze_json(invalid_offset).unwrap();
    assert!(r.findings.iter().any(|f| f.kind == "invalid_offset"));
}

#[test]
fn rejects_unbounded_or_invalid_json() {
    assert!(analyze_json(br#"{"tensors":[],"extra":true}"#).is_err());
    assert!(analyze_json(b"not json").is_err());
}

#[test]
fn confirms_aliases_from_element_bytes_not_overlapping_range_hulls() {
    let interleaved = br#"{"tensors":[{"name":"even","storage":{"id":"s","bytes":32},"view":{"offset":0,"shape":[4],"strides":[8],"element_bits":8,"writable":true}},{"name":"odd","storage":{"id":"s","bytes":32},"view":{"offset":4,"shape":[4],"strides":[8],"element_bits":8,"writable":true}}]}"#;
    let report = analyze_json(interleaved).unwrap();
    assert!(report.valid, "{:#?}", report.findings);

    let overlapping = br#"{"tensors":[{"name":"left","storage":{"id":"s","bytes":16},"view":{"offset":0,"shape":[2],"strides":[4],"element_bits":32,"writable":false}},{"name":"right","storage":{"id":"s","bytes":16},"view":{"offset":4,"shape":[2],"strides":[4],"element_bits":32,"writable":false}}]}"#;
    let report = analyze_json(overlapping).unwrap();
    assert_eq!(report.findings[0].kind, "read_only_overlap");
    let witness = report.findings[0].witness.as_ref().unwrap();
    assert_eq!(witness.byte, 4);
    assert_eq!(witness.indices, vec![vec![1], vec![0]]);
}

#[test]
fn detects_nonzero_internal_aliases_and_element_count_overflow() {
    let input = br#"{"tensors":[{"name":"self_alias","storage":{"id":"s","bytes":16},"view":{"offset":0,"shape":[2,2],"strides":[4,4],"element_bits":32,"writable":true}},{"name":"huge","storage":{"id":"h","bytes":64},"view":{"offset":0,"shape":[18446744073709551615,2],"strides":[8,4],"element_bits":32,"writable":false}}]}"#;
    let report = analyze_json(input).unwrap();
    let internal = report
        .findings
        .iter()
        .find(|finding| finding.kind == "overlapping_writable_view")
        .unwrap();
    let witness = internal.witness.as_ref().unwrap();
    assert_ne!(witness.indices[0], witness.indices[1]);
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.kind == "arithmetic_overflow"));
}

#[test]
fn validates_reinterpretation_against_storage_dtype_and_alignment() {
    let compatible = br#"{"tensors":[{"name":"packed","storage":{"id":"s","bytes":8,"element_bits":16},"view":{"offset":0,"shape":[2],"strides":[4],"element_bits":32,"writable":false,"reinterpret":true}}]}"#;
    assert!(analyze_json(compatible).unwrap().valid);

    let misaligned = br#"{"tensors":[{"name":"misaligned","storage":{"id":"s","bytes":8,"element_bits":16},"view":{"offset":2,"shape":[1],"strides":[4],"element_bits":32,"writable":false,"reinterpret":true}}]}"#;
    let report = analyze_json(misaligned).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.kind == "unsafe_reinterpretation"));

    let same_width_misaligned = br#"{"tensors":[{"name":"same_width","storage":{"id":"s","bytes":8,"element_bits":32},"view":{"offset":2,"shape":[1],"strides":[4],"element_bits":32,"writable":false,"reinterpret":true}}]}"#;
    let report = analyze_json(same_width_misaligned).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.kind == "unsafe_reinterpretation"));
}

#[test]
fn caps_pairwise_findings_and_reports_incomplete_analysis() {
    let mut manifest = String::from("{\"tensors\":[");
    for index in 0..142 {
        if index != 0 {
            manifest.push(',');
        }
        manifest.push_str(&format!(
            "{{\"name\":\"t{index}\",\"storage\":{{\"id\":\"s\",\"bytes\":4}},\"view\":{{\"offset\":0,\"shape\":[1],\"strides\":[4],\"element_bits\":32,\"writable\":true}}}}"
        ));
    }
    manifest.push_str("]}");

    let report = analyze_json(manifest.as_bytes()).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.kind == "analysis_limit"));
    assert!(report.findings.len() <= 10_142);
}
