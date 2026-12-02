use parquet::{
    data_type::Int32Type,
    file::{properties::WriterProperties, writer::SerializedFileWriter},
    schema::parser::parse_message_type,
};
use std::{fs::File, process::Command, sync::Arc};

fn fixture(path: &std::path::Path) {
    let schema = Arc::new(parse_message_type("message schema { optional int32 age; }").unwrap());
    let props = Arc::new(WriterProperties::builder().build());
    let file = File::create(path).unwrap();
    let mut writer = SerializedFileWriter::new(file, schema, props).unwrap();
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
}

#[test]
fn cli_prunes_and_emits_stable_json() {
    let path = std::env::temp_dir().join(format!(
        "parquet-rowgroup-pruner-cli-{}.parquet",
        std::process::id()
    ));
    fixture(&path);
    let invoke = || {
        Command::new(env!("CARGO_BIN_EXE_parquet-rowgroup-pruner"))
            .arg(&path)
            .args(["--predicate", "age >= 30"])
            .output()
            .unwrap()
    };
    let first = invoke();
    let second = invoke();
    std::fs::remove_file(path).unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout);
    let output: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(output["row_groups"][0]["selected"], false);
    assert_eq!(output["row_groups"][1]["selected"], true);
    assert_eq!(output["row_groups"][0]["evidence"][0]["decision"], "pruned");
}
