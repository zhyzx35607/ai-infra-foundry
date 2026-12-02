use parquet::{
    data_type::Int32Type,
    file::{properties::WriterProperties, writer::SerializedFileWriter},
    schema::parser::parse_message_type,
};
use parquet_pruning_planner::{plan_file, Predicate, Scalar};
use std::{fs::File, process::Command, sync::Arc};

#[test]
fn cli_reports_pruning_and_scan_cost_from_bounded_fixture() {
    let path = std::env::temp_dir().join(format!("parquet-planner-{}.parquet", std::process::id()));
    let schema = Arc::new(parse_message_type("message schema { optional int32 age; }").unwrap());
    let props = Arc::new(WriterProperties::builder().build());
    let mut writer =
        SerializedFileWriter::new(File::create(&path).unwrap(), schema, props).unwrap();
    for values in [&[1, 4][..], &[40, 50][..]] {
        let mut group = writer.next_row_group().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<Int32Type>()
            .write_batch(values, Some(&[1; 2]), None)
            .unwrap();
        column.close().unwrap();
        group.close().unwrap();
    }
    writer.close().unwrap();

    let predicate = Predicate::Ge {
        column: "age".into(),
        value: Scalar::Number(30.0),
    };
    let library_report = plan_file(&path, &predicate, 1_048_576, 64).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_parquet-pruning-planner"))
        .arg(&path)
        .args([
            "--predicate",
            r#"{"op":"ge","column":"age","value":30}"#,
            "--max-metadata-bytes",
            "1048576",
        ])
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["total_row_groups"], 2);
    assert_eq!(report["selected_row_groups"], 1);
    assert_eq!(
        report["estimated_scan_bytes"],
        library_report.estimated_scan_bytes
    );
    assert_eq!(report["row_groups"][0]["selected"], false);
    assert_eq!(report["row_groups"][0]["evidence"][0]["decision"], "pruned");
    assert_eq!(report["row_groups"][1]["selected"], true);
    assert_eq!(
        report["estimated_scan_bytes"],
        report["row_groups"][1]["scan_bytes"]
    );
    assert!(
        report["total_scan_bytes"].as_i64().unwrap()
            > report["estimated_scan_bytes"].as_i64().unwrap()
    );
}
