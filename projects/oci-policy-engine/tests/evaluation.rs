use oci_policy_engine::{evaluate, Manifest, Policy};

fn policy(raw: &str) -> Policy {
    serde_json::from_str(raw).unwrap()
}

#[test]
fn evaluates_allow_platform_digest_and_layer_policy() {
    let raw = br#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":20},"layers":[{"mediaType":"application/vnd.oci.image.layer.v1.tar","digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":42}],"annotations":{"org.example.version":"1"}}"#;
    let m: Manifest = serde_json::from_slice(raw).unwrap();
    let p = policy(
        r#"{"digest_algorithms":["sha256"],"max_layer_bytes":50,"max_total_layer_bytes":50,"required_labels":["org.example.version"],"allowed_media_types":["application/vnd.oci.image.layer.v1.tar","application/vnd.oci.image.config.v1+json"]}"#,
    );
    assert!(evaluate(&m, raw, &p).passed);
}

#[test]
fn reports_platform_digest_and_size_findings_in_stable_order() {
    let raw = br#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","size":99,"platform":{"os":"linux","architecture":"arm64"}}]}"#;
    let m: Manifest = serde_json::from_slice(raw).unwrap();
    let p = policy(
        r#"{"allowed_platforms":[{"os":"linux","architecture":"amd64"}],"max_manifest_bytes":10,"digest_algorithms":["sha256"]}"#,
    );
    let first = evaluate(&m, raw, &p);
    assert!(!first.passed);
    assert!(first.findings.iter().any(|f| f.code == "platform_denied"));
    assert!(first
        .findings
        .iter()
        .any(|f| f.code == "manifest_too_large"));
    assert_eq!(first, evaluate(&m, raw, &p));
}

#[test]
fn malformed_descriptors_and_deny_rules_fail_closed() {
    let raw =
        br#"{"schemaVersion":2,"layers":[{"mediaType":"bad","digest":"sha256:nope","size":7}]}"#;
    let m: Manifest = serde_json::from_slice(raw).unwrap();
    let p = policy(r#"{"deny_digests":["sha256:00"]}"#);
    let report = evaluate(&m, raw, &p);
    assert!(report.findings.iter().any(|f| f.code == "invalid_digest"));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "invalid_media_type"));
}
