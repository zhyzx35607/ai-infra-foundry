use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn annotate_then_validate_preserves_document() {
    let binary = env!("CARGO_BIN_EXE_boundary");
    let fixture = include_str!("../fixtures/messages.jsonl");
    let mut annotate = Command::new(binary)
        .arg("annotate")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    annotate
        .stdin
        .take()
        .unwrap()
        .write_all(fixture.as_bytes())
        .unwrap();
    let annotated = annotate.wait_with_output().unwrap();
    assert_eq!(annotated.status.code(), Some(1));
    let output = String::from_utf8(annotated.stdout).unwrap();
    let documents: Vec<String> = output
        .lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            serde_json::to_string(&value["document"]).unwrap()
        })
        .collect();
    let mut validate = Command::new(binary)
        .arg("validate")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = output.lines().collect::<Vec<_>>().join("\n") + "\n";
    validate
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let validated = validate.wait_with_output().unwrap();
    assert_eq!(validated.status.code(), Some(1));
    for (line, expected) in String::from_utf8(validated.stdout)
        .unwrap()
        .lines()
        .zip(documents)
    {
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&value["document"]).unwrap(), expected);
    }
}
