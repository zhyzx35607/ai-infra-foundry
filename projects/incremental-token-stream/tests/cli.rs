use std::io::Write;
use std::process::{Command, Stdio};

fn tokenize(chunk_size: usize, input: &[u8]) -> std::process::Output {
    let merges = format!("{}/tests/fixtures/merges.txt", env!("CARGO_MANIFEST_DIR"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_incremental-token-stream"))
        .args([
            "--chunk-size",
            &chunk_size.to_string(),
            "--max-input",
            "64",
            "--merges",
            &merges,
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokenizer CLI");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input)
        .expect("write fixture to stdin");
    child.wait_with_output().expect("wait for tokenizer CLI")
}

fn tokenize_file(chunk_size: usize, path: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_incremental-token-stream"))
        .args([
            "--chunk-size",
            &chunk_size.to_string(),
            "--max-input",
            "64",
            "--merges",
            &format!("{}/tests/fixtures/merges.txt", env!("CARGO_MANIFEST_DIR")),
            path,
        ])
        .output()
        .expect("run tokenizer CLI on file")
}

fn summary_field(summary: &str, field: &str) -> u64 {
    let marker = format!("\"{field}\":");
    summary
        .split_once(&marker)
        .expect("summary field")
        .1
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .expect("numeric value")
        .parse()
        .expect("summary number")
}

#[test]
fn stdin_tokenization_is_independent_of_read_chunk_size() {
    let fixture = b"abcabx\n";
    let expected = concat!(
        "{\"id\":301,\"start\":0,\"end\":3}\n",
        "{\"id\":300,\"start\":3,\"end\":5}\n",
        "{\"id\":120,\"start\":5,\"end\":6}\n",
        "{\"id\":10,\"start\":6,\"end\":7}\n",
    );
    let fixture_path = format!("{}/tests/fixtures/input.txt", env!("CARGO_MANIFEST_DIR"));
    assert_eq!(std::fs::read(&fixture_path).unwrap(), fixture);

    for chunk_size in [1, 7, 4096] {
        for output in [
            tokenize(chunk_size, fixture),
            tokenize_file(chunk_size, &fixture_path),
        ] {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
            let summary = String::from_utf8(output.stderr).unwrap();
            assert_eq!(summary_field(&summary, "tokens"), 4);
            assert_eq!(summary_field(&summary, "input_bytes"), fixture.len() as u64);
            assert!(summary_field(&summary, "peak_buffered_bytes") <= fixture.len() as u64);
        }
    }
}

#[test]
fn stdin_input_limit_is_enforced() {
    let output = tokenize(1, b"abcabx".repeat(11).as_slice());
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("configured limit of 64 bytes"));
}
