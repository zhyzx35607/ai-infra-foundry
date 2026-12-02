use delta_snapshot_resolver::{read_jsonl, resolve, DEFAULT_MAX_LINE_BYTES};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

struct Table(PathBuf);
impl Table {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "delta-resolver-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(p.join("_delta_log")).unwrap();
        Self(p)
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join("_delta_log").join(name), text).unwrap()
    }
}
impl Drop for Table {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
const META: &str = r#"{"metaData":{"id":"table-1","format":{"provider":"parquet","options":{}},"schemaString":"{}","partitionColumns":[],"configuration":{}}}"#;
const PROTOCOL: &str = r#"{"protocol":{"minReaderVersion":1,"minWriterVersion":2}}"#;

#[test]
fn checkpoint_bootstrap_matches_full_replay_after_remove_and_orders_paths() {
    let full = Table::new();
    full.write("00000000000000000000.json",&format!("{PROTOCOL}\n{META}\n{{\"add\":{{\"path\":\"z.parquet\",\"size\":9}}}}\n{{\"add\":{{\"path\":\"a.parquet\",\"size\":4}}}}\n"));
    full.write(
        "00000000000000000001.json",
        "{\"remove\":{\"path\":\"z.parquet\"}}\n{\"add\":{\"path\":\"m.parquet\",\"size\":5}}\n",
    );
    let expected = resolve(&full.0, 1, DEFAULT_MAX_LINE_BYTES).unwrap();
    let checkpointed = Table::new();
    checkpointed.write("00000000000000000001.checkpoint.0000000001.0000000001.json",&format!("{PROTOCOL}\n{META}\n{{\"add\":{{\"path\":\"a.parquet\",\"size\":4}}}}\n{{\"add\":{{\"path\":\"m.parquet\",\"size\":5}}}}\n"));
    let actual = resolve(&checkpointed.0, 1, DEFAULT_MAX_LINE_BYTES).unwrap();
    assert_eq!(expected, actual);
    assert_eq!(
        actual
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        vec!["a.parquet", "m.parquet"]
    );
}

#[test]
fn reports_missing_versions_unsupported_features_and_oversized_lines() {
    let t = Table::new();
    t.write(
        "00000000000000000000.json",
        &format!("{PROTOCOL}\n{META}\n"),
    );
    assert!(resolve(&t.0, 1, DEFAULT_MAX_LINE_BYTES)
        .unwrap_err()
        .to_string()
        .contains("missing commit version 1"));
    t.write("00000000000000000001.json", "{\"protocol\":{\"minReaderVersion\":3,\"minWriterVersion\":7,\"writerFeatures\":[\"futureFeature\"]}}\n");
    assert!(resolve(&t.0, 1, DEFAULT_MAX_LINE_BYTES)
        .unwrap_err()
        .to_string()
        .contains("unsupported protocol feature"));
    let path = t.0.join("oversized.jsonl");
    fs::write(&path, "{\"commitInfo\":{}}\n").unwrap();
    assert!(read_jsonl(&path, 0, 5)
        .unwrap_err()
        .to_string()
        .contains("exceeds limit"));
}

#[test]
fn malformed_action_has_file_and_line_diagnostic() {
    let t = Table::new();
    t.write("00000000000000000000.json", "{\"add\":{\"path\":3}}\n");
    let e = resolve(&t.0, 0, DEFAULT_MAX_LINE_BYTES)
        .unwrap_err()
        .to_string();
    assert!(e.contains("00000000000000000000.json:1"));
}
