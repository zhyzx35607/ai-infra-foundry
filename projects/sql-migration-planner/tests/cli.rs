use std::process::{Command, Stdio};

#[test]
fn plans_later_referenced_table_first_stably() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sql-migration-planner"))
        .args(["--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"CREATE TABLE child (id INT, parent_id INT REFERENCES parent(id)); CREATE TABLE independent (id INT); CREATE TABLE parent (id INT);")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let tables: Vec<_> = result["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step["operation"]["table"].as_str())
        .collect();
    assert_eq!(tables, ["independent", "parent", "child"]);
}
