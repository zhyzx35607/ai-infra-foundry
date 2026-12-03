use binary_layout_analyzer::json::{parse_json, Value};
use binary_layout_analyzer::layout::layout_record;
use binary_layout_analyzer::schema::parse_schema;
use std::io::Write;
use std::process::{Command, Output, Stdio};

const SCHEMA: &str = r#"
{
  "root": "Frame",
  "records": {
    "Header": {"fields": [
      {"name": "length", "type": "u16"},
      {"name": "flags", "type": "u8"}
    ]},
    "Frame": {"fields": [
      {"name": "kind", "type": "u8"},
      {"name": "items", "type": "u32", "count": 2},
      {"name": "header", "type": "Header"},
      {"name": "tail", "type": "u8", "align": 8}
    ]}
  },
  "profiles": {
    "host": {"endianness": "little", "packing": 8, "max_alignment": 8},
    "wire": {"endianness": "big", "packing": 1, "max_alignment": 8}
  }
}
"#;

#[test]
fn nested_layouts_padding_and_profile_comparisons_are_deterministic() {
    let default_first = run_cli(&[]);
    let default_second = run_cli(&[]);
    assert!(default_first.status.success());
    assert_eq!(default_first.stdout, default_second.stdout);

    let compare_args = ["--compare", "wire,host"];
    let first = run_cli(&compare_args);
    let second = run_cli(&compare_args);
    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
    let report = json_output(&first);

    let wire = layout_for(&report, "wire");
    let host = layout_for(&report, "host");
    assert_eq!(number(wire, "size"), 13);
    assert_eq!(number(field(wire, "items"), "offset"), 1);
    assert_eq!(number(field(wire, "header"), "offset"), 9);
    assert_eq!(number(host, "size"), 24);
    assert_eq!(number(host, "alignment"), 8);
    assert_eq!(number(field(host, "items"), "offset"), 4);
    assert_eq!(number(field(host, "header"), "offset"), 12);
    assert_eq!(number(field(host, "tail"), "offset"), 16);

    let host_profile = profile_for(&report, "host");
    assert_eq!(number(host_profile, "padding_bytes"), 11);
    let root_padding = member(host_profile, "layout");
    let padding = member(root_padding, "padding").as_array().unwrap();
    assert_eq!(padding.len(), 2);
    assert_eq!(number(&padding[0], "offset"), 1);
    assert_eq!(number(&padding[0], "size"), 3);
    assert_eq!(number(&padding[1], "offset"), 17);
    assert_eq!(number(&padding[1], "size"), 7);

    let nested_header = member(field(host, "header"), "nested");
    assert_eq!(number(nested_header, "size"), 4);
    assert_eq!(
        number(
            &member(nested_header, "padding").as_array().unwrap()[0],
            "offset"
        ),
        3
    );

    let diagnostics = member(wire, "diagnostics").as_array().unwrap();
    assert!(diagnostics.iter().any(|diagnostic| {
        string(diagnostic, "code") == "unaligned_field" && string(diagnostic, "field") == "items"
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        string(diagnostic, "code") == "unaligned_field"
            && string(diagnostic, "field") == "header.length"
    }));

    let comparison = &member(&report, "comparisons").as_array().unwrap()[0];
    assert_eq!(member(comparison, "endianness_changed"), &Value::Bool(true));
    let differences = member(comparison, "differences").as_array().unwrap();
    assert!(differences.iter().any(|difference| {
        string(difference, "path") == "items[]"
            && string(difference, "kind") == "offset"
            && number(difference, "left_offset") == 1
            && number(difference, "right_offset") == 4
    }));
    assert!(differences.iter().any(|difference| {
        string(difference, "path") == "header.length"
            && number(difference, "left_offset") == 9
            && number(difference, "right_offset") == 12
    }));
}

#[test]
fn recursive_and_overflowing_layouts_return_specific_diagnostics() {
    let recursive = parse_schema(
        r#"{"root":"A","records":{"A":{"fields":[{"name":"b","type":"B"}]},"B":{"fields":[{"name":"a","type":"A"}]}},"profiles":{"p":{"endianness":"little"}}}"#,
    )
    .unwrap();
    let error = layout_record(&recursive, "A", "p").unwrap_err();
    assert_eq!(error[0].code, "recursive_layout");

    let overflowing = parse_schema(
        r#"{"root":"Huge","records":{"Huge":{"fields":[{"name":"values","type":"u64","count":18446744073709551615}]}},"profiles":{"p":{"endianness":"little"}}}"#,
    )
    .unwrap();
    let error = layout_record(&overflowing, "Huge", "p").unwrap_err();
    assert_eq!(error[0].code, "layout_overflow");
}

#[test]
fn nested_alignment_diagnostics_use_absolute_offsets_without_expanding_arrays() {
    let schema = parse_schema(
        r#"{"root":"Frame","records":{"Word":{"fields":[{"name":"tag","type":"u8"},{"name":"value","type":"u16"}]},"Half":{"fields":[{"name":"value","type":"u16"}]},"Frame":{"fields":[{"name":"lead","type":"u8"},{"name":"single","type":"Word"},{"name":"marker","type":"u8"},{"name":"bad","type":"Half"},{"name":"many","type":"Word","count":2}]}},"profiles":{"packed":{"endianness":"little","packing":1}}}"#,
    )
    .unwrap();
    let layout = layout_record(&schema, "Frame", "packed").unwrap();

    assert!(layout
        .diagnostics
        .iter()
        .all(|diagnostic| diagnostic.field.as_deref() != Some("single.value")));
    assert!(layout.diagnostics.iter().any(|diagnostic| {
        diagnostic.field.as_deref() == Some("bad.value") && diagnostic.message.contains("offset 5")
    }));
    assert!(layout.diagnostics.iter().any(|diagnostic| {
        diagnostic.field.as_deref() == Some("many.value")
            && diagnostic.message.contains("offset 11")
    }));
}

fn run_cli(args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_binary-layout-analyzer"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(SCHEMA.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn json_output(output: &Output) -> Value {
    parse_json(std::str::from_utf8(&output.stdout).unwrap()).unwrap()
}

fn member<'a>(value: &'a Value, name: &str) -> &'a Value {
    value.as_object().unwrap().get(name).unwrap()
}

fn string<'a>(value: &'a Value, name: &str) -> &'a str {
    member(value, name).as_str().unwrap()
}

fn number(value: &Value, name: &str) -> u64 {
    member(value, name).as_u64().unwrap()
}

fn profile_for<'a>(report: &'a Value, name: &str) -> &'a Value {
    member(report, "layouts")
        .as_array()
        .unwrap()
        .iter()
        .find(|profile| string(profile, "name") == name)
        .unwrap()
}

fn layout_for<'a>(report: &'a Value, name: &str) -> &'a Value {
    member(profile_for(report, name), "layout")
}

fn field<'a>(layout: &'a Value, name: &str) -> &'a Value {
    member(layout, "fields")
        .as_array()
        .unwrap()
        .iter()
        .find(|field| string(field, "name") == name)
        .unwrap()
}
