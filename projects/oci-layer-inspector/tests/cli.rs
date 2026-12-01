use std::process::Command;

#[test]
fn oci_layout_report_is_deterministic() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures");
    let run_once = || {
        Command::new(env!("CARGO_BIN_EXE_oci-layer-inspector"))
            .arg(root)
            .output()
            .unwrap()
    };
    let first = run_once();
    let second = run_once();
    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["layers"].as_array().unwrap().len(), 2);
    assert_eq!(report["layers"][1]["replaced_bytes"], 3);
}

#[test]
fn cli_rejects_adversarial_fixtures() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
    let cases = [
        ("adversarial/malformed-path.tar.gz", vec![]),
        ("adversarial/digest-mismatch", vec![]),
        (
            "adversarial/expansion.tar.gz",
            vec!["--max-expanded", "1024"],
        ),
    ];
    for (input, args) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_oci-layer-inspector"))
            .args(&args)
            .arg(format!("{root}{input}"))
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "fixture {input} unexpectedly passed"
        );
    }
}
