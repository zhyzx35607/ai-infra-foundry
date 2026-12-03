use std::path::PathBuf;
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn run_join(left: &str, right: &str, format: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_vectorized-hash-join"))
        .args([
            "--left",
            fixture(left).to_str().unwrap(),
            "--right",
            fixture(right).to_str().unwrap(),
            "--format",
            format,
            "--key",
            "id",
            "--join",
            "full",
            "--null-keys",
            "equal",
        ])
        .output()
        .unwrap()
}

fn assert_csv_row(actual: &[String], expected: &[&str]) {
    assert_eq!(
        actual
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        expected
    );
}

#[test]
fn jsonl_full_join_emits_projected_source_rows_and_matches_null_keys() {
    let output = run_join("left.jsonl", "right.jsonl", "jsonl");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["left"]["payload"], "left-one");
    assert_eq!(rows[0]["right"]["payload"], "right-one");
    assert_eq!(rows[1]["left"]["payload"], "left-null");
    assert_eq!(rows[1]["right"]["payload"], "right-null");
    assert_eq!(rows[2]["left"]["payload"], "left-three");
    assert!(rows[2]["right"].is_null());
    assert!(rows[3]["left"].is_null());
    assert_eq!(rows[3]["right"]["payload"], "right-four");
}

#[test]
fn csv_full_join_writes_prefixed_columns_and_unmatched_rows() {
    let output = run_join("left.csv", "right.csv", "csv");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut reader = csv::Reader::from_reader(output.stdout.as_slice());
    assert_eq!(
        reader.headers().unwrap().iter().collect::<Vec<_>>(),
        vec!["left.id", "left.payload", "right.id", "right.payload"]
    );
    let rows: Vec<Vec<String>> = reader
        .records()
        .map(|record| record.unwrap().iter().map(str::to_owned).collect())
        .collect();

    assert_eq!(rows.len(), 4);
    assert_csv_row(&rows[0], &["1", "left-one", "1", "right-one"]);
    assert_csv_row(&rows[1], &["", "left-null", "", "right-null"]);
    assert_csv_row(&rows[2], &["3", "left-three", "", ""]);
    assert_csv_row(&rows[3], &["", "", "4", "right-four"]);
}
