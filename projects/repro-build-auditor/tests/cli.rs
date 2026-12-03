use std::fs::{self, File};
use std::io::Write;
use std::process::Command;

fn tar_file(path: &std::path::Path, items: &[(&str, &[u8], u64)]) {
    tar_file_with_owner(path, items, 0, 0);
}

fn tar_file_with_owner(path: &std::path::Path, items: &[(&str, &[u8], u64)], uid: u64, gid: u64) {
    let file = File::create(path).unwrap();
    let mut builder = tar::Builder::new(file);
    for (name, bytes, mtime) in items {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(*mtime);
        header.set_uid(uid);
        header.set_gid(gid);
        header.set_cksum();
        builder.append_data(&mut header, *name, *bytes).unwrap();
    }
    builder.finish().unwrap();
}

fn tar_with_root_directory(path: &std::path::Path) {
    let file = File::create(path).unwrap();
    let mut builder = tar::Builder::new(file);
    let mut directory = tar::Header::new_gnu();
    directory.set_entry_type(tar::EntryType::Directory);
    directory.set_size(0);
    directory.set_mode(0o755);
    directory.set_mtime(10);
    directory.set_uid(0);
    directory.set_gid(0);
    directory.set_cksum();
    builder
        .append_data(&mut directory, "./", std::io::empty())
        .unwrap();
    let mut regular = tar::Header::new_gnu();
    regular.set_size(4);
    regular.set_mode(0o644);
    regular.set_mtime(10);
    regular.set_uid(0);
    regular.set_gid(0);
    regular.set_cksum();
    builder
        .append_data(&mut regular, "./file", &b"same"[..])
        .unwrap();
    builder.finish().unwrap();
}

fn zip_file(path: &std::path::Path, items: &[(&str, &[u8], u8)]) {
    let mut archive = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, bytes, day) in items {
        let timestamp = zip::DateTime::from_date_and_time(2024, 1, *day, 0, 0, 0).unwrap();
        let options = zip::write::SimpleFileOptions::default().last_modified_time(timestamp);
        if name.ends_with('/') {
            archive.add_directory(*name, options).unwrap();
        } else {
            archive.start_file(*name, options).unwrap();
            archive.write_all(bytes).unwrap();
        }
    }
    archive.finish().unwrap();
}

fn run(before: &std::path::Path, after: &std::path::Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_repro-build-auditor"))
        .arg("--before")
        .arg(before)
        .arg("--after")
        .arg(after)
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn cli_reports_order_timestamp_content_and_rejects_traversal() {
    let temp = tempfile::tempdir().unwrap();
    let before = temp.path().join("before.tar");
    let reordered = temp.path().join("reordered.tar");
    let changed_time = temp.path().join("time.tar");
    let changed_owner = temp.path().join("owner.tar");
    let changed_content = temp.path().join("content.tar");
    tar_file(&before, &[("a.txt", b"alpha", 10), ("b.txt", b"beta", 10)]);
    tar_file(
        &reordered,
        &[("b.txt", b"beta", 10), ("a.txt", b"alpha", 10)],
    );
    tar_file(
        &changed_time,
        &[("a.txt", b"alpha", 20), ("b.txt", b"beta", 20)],
    );
    tar_file_with_owner(
        &changed_owner,
        &[("a.txt", b"alpha", 10), ("b.txt", b"beta", 10)],
        1000,
        1000,
    );
    tar_file(
        &changed_content,
        &[("a.txt", b"alter", 10), ("b.txt", b"beta", 10)],
    );

    let ordered = run(&before, &reordered, &[]);
    assert!(ordered.status.success());
    assert_eq!(String::from_utf8_lossy(&ordered.stdout).lines().count(), 1);
    let ordered_report: serde_json::Value = serde_json::from_slice(&ordered.stdout).unwrap();
    assert_eq!(ordered_report["status"], "normalized-identical");
    assert_eq!(ordered_report["entries"][0]["before_order"], 0);
    assert_eq!(ordered_report["entries"][0]["after_order"], 1);
    assert!(ordered_report["entries"][0]["raw_different"]
        .as_bool()
        .unwrap());
    assert!(!ordered_report["entries"][0]["normalized_different"]
        .as_bool()
        .unwrap());
    let order_sensitive = run(&before, &reordered, &["--no-normalize-archive-order"]);
    assert!(order_sensitive.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&order_sensitive.stdout).unwrap()["status"],
        "differing"
    );
    let time = run(&before, &changed_time, &["--normalize-timestamps"]);
    assert!(time.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&time.stdout).unwrap()["status"],
        "normalized-identical"
    );
    let owner = run(&before, &changed_owner, &["--normalize-ownership"]);
    assert!(owner.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&owner.stdout).unwrap()["status"],
        "normalized-identical"
    );
    let content = run(&before, &changed_content, &["--normalize-timestamps"]);
    assert!(content.status.success());
    let content_report: serde_json::Value = serde_json::from_slice(&content.stdout).unwrap();
    assert_eq!(content_report["status"], "differing");
    assert_eq!(content_report["entries"].as_array().unwrap().len(), 1);
    assert_eq!(content_report["entries"][0]["path"], "a.txt");
    assert!(content_report["entries"][0]["raw_different"]
        .as_bool()
        .unwrap());
    assert!(content_report["entries"][0]["normalized_different"]
        .as_bool()
        .unwrap());

    let traversal = temp.path().join("traversal.tar");
    let mut raw = File::create(&traversal).unwrap();
    let mut header = [0u8; 512];
    header[..10].copy_from_slice(b"../escape\0");
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(b"00000000005\0");
    header[136..148].copy_from_slice(b"00000000012\0");
    header[148..156].fill(b' ');
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u64 = header.iter().map(|byte| u64::from(*byte)).sum();
    let checksum_text = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(checksum_text.as_bytes());
    raw.write_all(&header).unwrap();
    raw.write_all(b"unsafe").unwrap();
    assert!(!run(&before, &traversal, &[]).status.success());
}

#[test]
fn directory_comparison_is_streamed_and_entry_limit_is_enforced() {
    let temp = tempfile::tempdir().unwrap();
    let left = temp.path().join("left");
    let right = temp.path().join("right");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    File::create(left.join("a"))
        .unwrap()
        .write_all(b"same")
        .unwrap();
    File::create(right.join("a"))
        .unwrap()
        .write_all(b"same")
        .unwrap();
    let equal = run(&left, &right, &[]);
    assert!(equal.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&equal.stdout).unwrap()["status"],
        "identical"
    );
    assert!(run(&left, &right, &["--max-entries", "1"]).status.success());
    assert!(!run(&left, &right, &["--max-entries", "0"]).status.success());
    assert!(run(&left, &right, &["--max-expanded-bytes", "4"])
        .status
        .success());
    assert!(!run(&left, &right, &["--max-expanded-bytes", "3"])
        .status
        .success());
}

#[test]
fn changed_directory_entries_are_reported_as_one_jsonl_record() {
    let temp = tempfile::tempdir().unwrap();
    let before = temp.path().join("before");
    let after = temp.path().join("after");
    fs::create_dir_all(&before).unwrap();
    fs::create_dir_all(&after).unwrap();
    File::create(before.join("change"))
        .unwrap()
        .write_all(b"old")
        .unwrap();
    File::create(before.join("removed"))
        .unwrap()
        .write_all(b"gone")
        .unwrap();
    File::create(after.join("change"))
        .unwrap()
        .write_all(b"new")
        .unwrap();
    File::create(after.join("added"))
        .unwrap()
        .write_all(b"new")
        .unwrap();

    let output = run(&before, &after, &[]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "differing");
    assert_eq!(
        report["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["added", "change", "removed"]
    );
    assert!(report["entries"][0]["before"].is_null());
    assert!(report["entries"][0]["after"].is_object());
    assert!(report["entries"][1]["before"].is_object());
    assert!(report["entries"][1]["after"].is_object());
    assert!(report["entries"][2]["before"].is_object());
    assert!(report["entries"][2]["after"].is_null());
}

#[test]
fn directory_and_archive_inputs_compare_after_metadata_normalization() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("directory");
    let tar_archive = temp.path().join("archive.tar");
    let zip_archive = temp.path().join("archive.zip");
    fs::create_dir(&directory).unwrap();
    File::create(directory.join("file"))
        .unwrap()
        .write_all(b"same")
        .unwrap();
    tar_with_root_directory(&tar_archive);
    zip_file(&zip_archive, &[("./", b"", 1), ("./file", b"same", 1)]);

    for archive in [&tar_archive, &zip_archive] {
        let output = run(
            &directory,
            archive,
            &["--normalize-timestamps", "--normalize-ownership"],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["status"], "normalized-identical");
        assert_eq!(report["entries"].as_array().unwrap().len(), 1);
        assert!(report["entries"][0]["raw_different"].as_bool().unwrap());
        assert!(!report["entries"][0]["normalized_different"]
            .as_bool()
            .unwrap());
    }
}

#[test]
fn cli_rejects_malformed_archives_and_expanded_size_overflow() {
    let temp = tempfile::tempdir().unwrap();
    let valid = temp.path().join("valid.tar");
    let malformed = temp.path().join("malformed.tar");
    tar_file(&valid, &[("file", b"content", 1)]);
    File::create(&malformed)
        .unwrap()
        .write_all(b"not a tar archive")
        .unwrap();

    assert!(!run(&valid, &malformed, &[]).status.success());
    assert!(run(&valid, &valid, &["--max-expanded-bytes", "7"])
        .status
        .success());
    assert!(!run(&valid, &valid, &["--max-expanded-bytes", "6"])
        .status
        .success());
}

#[test]
fn zip_entries_report_normalized_metadata_and_enforce_archive_limits() {
    let temp = tempfile::tempdir().unwrap();
    let before = temp.path().join("before.zip");
    let changed_time = temp.path().join("changed-time.zip");
    let traversal = temp.path().join("traversal.zip");
    let many_entries = temp.path().join("many-entries.zip");
    zip_file(&before, &[("file.txt", b"same", 1)]);
    zip_file(&changed_time, &[("file.txt", b"same", 2)]);
    zip_file(&traversal, &[("../escape", b"unsafe", 1)]);
    zip_file(&many_entries, &[("one", b"1", 1), ("two", b"2", 1)]);

    let time = run(&before, &changed_time, &["--normalize-timestamps"]);
    assert!(time.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&time.stdout).unwrap()["status"],
        "normalized-identical"
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&time.stdout).unwrap()["entries"][0]["before"]
            ["timestamp"],
        1704067200
    );
    assert!(run(&before, &before, &["--max-expanded-bytes", "4"])
        .status
        .success());
    assert!(!run(&before, &before, &["--max-expanded-bytes", "3"])
        .status
        .success());
    assert!(run(&before, &before, &["--max-path-bytes", "8"])
        .status
        .success());
    assert!(!run(&before, &before, &["--max-path-bytes", "7"])
        .status
        .success());
    assert!(!run(&before, &traversal, &[]).status.success());
    assert!(!run(&many_entries, &before, &["--max-entries", "1"])
        .status
        .success());
    assert!(run(&many_entries, &before, &["--max-entries", "2"])
        .status
        .success());
}
