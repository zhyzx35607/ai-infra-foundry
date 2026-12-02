use std::{fs, process::Command};

#[test]
fn cli_emits_one_result_per_file_and_continues_after_diagnostics() {
    let dir = std::env::temp_dir().join(format!("parquet-auditor-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let good_a = dir.join("a.parquet");
    let bad = dir.join("bad.parquet");
    let good_b = dir.join("b.parquet");
    let index = dir.join("index.parquet");
    let generator = env!("CARGO_BIN_EXE_fixture-gen");
    for (path, mode) in [
        (&good_a, None),
        (&bad, Some("bad-range")),
        (&good_b, None),
        (&index, Some("page-index")),
    ] {
        let mut command = Command::new(generator);
        command.arg(path);
        if let Some(mode) = mode {
            command.arg(mode);
        }
        assert!(command.status().unwrap().success());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_parquet-page-auditor"))
        .args([&good_a, &bad, &good_b, &index])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let lines: Vec<_> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["diagnostics"].as_array().unwrap().len(), 0);
    assert_eq!(
        lines[1]["diagnostics"][0]["code"],
        "PARQUET_CHUNK_OUT_OF_BOUNDS"
    );
    assert_eq!(lines[2]["diagnostics"].as_array().unwrap().len(), 0);
    assert_eq!(
        lines[3]["diagnostics"][0]["code"],
        "PARQUET_PAGE_INDEX_OUT_OF_BOUNDS"
    );

    let limited = Command::new(env!("CARGO_BIN_EXE_parquet-page-auditor"))
        .args(["--max-metadata-bytes", "0"])
        .arg(&good_a)
        .output()
        .unwrap();
    assert!(!limited.status.success());
    let limited_json: serde_json::Value = serde_json::from_slice(&limited.stdout).unwrap();
    assert_eq!(
        limited_json["diagnostics"][0]["code"],
        "PARQUET_METADATA_TOO_LARGE"
    );
    fs::remove_dir_all(dir).unwrap();
}
