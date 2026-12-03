use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tar_archive_auditor::{inspect, Limits};

const BLOCK: usize = 512;

fn tar(items: &[(&str, u8, &[u8], &str)]) -> Vec<u8> {
    let mut archive = Vec::new();
    for (path, kind, body, link) in items {
        let mut header = [0; BLOCK];
        put(&mut header[..100], path.as_bytes());
        put(&mut header[100..108], b"0000644\0");
        put(&mut header[108..116], b"0000000\0");
        put(&mut header[116..124], b"0000000\0");
        put(
            &mut header[124..136],
            format!("{:011o}\0", body.len()).as_bytes(),
        );
        put(&mut header[136..148], b"00000000000\0");
        header[148..156].fill(b' ');
        header[156] = *kind;
        put(&mut header[157..257], link.as_bytes());
        put(&mut header[257..263], b"ustar\0");
        let checksum: u64 = header.iter().map(|byte| u64::from(*byte)).sum();
        put(
            &mut header[148..156],
            format!("{checksum:06o}\0 ").as_bytes(),
        );
        archive.extend_from_slice(&header);
        archive.extend_from_slice(body);
        archive.resize(archive.len() + (BLOCK - body.len() % BLOCK) % BLOCK, 0);
    }
    archive.resize(archive.len() + 2 * BLOCK, 0);
    archive
}

fn put(field: &mut [u8], value: &[u8]) {
    assert!(value.len() <= field.len());
    field[..value.len()].copy_from_slice(value);
}

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join(format!(".audit-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_code(report: &tar_archive_auditor::Report, code: &str) -> bool {
    report.findings.iter().any(|finding| finding.code == code)
}

struct Chunked(Cursor<Vec<u8>>);

impl Read for Chunked {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let amount = buffer.len().min(7);
        self.0.read(&mut buffer[..amount])
    }
}

fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let suffix = format!(" {key}={value}\n");
    let mut length = suffix.len() + 1;
    loop {
        let record = format!("{length}{suffix}");
        if record.len() == length {
            return record.into_bytes();
        }
        length = record.len();
    }
}

#[test]
fn valid_plan_and_adversarial_streams_are_read_only() {
    let valid = tar(&[
        ("dir", b'5', b"", ""),
        ("dir/file", b'0', b"abc", ""),
        ("dir/alias", b'2', b"", "file"),
        ("dir/hard-alias", b'1', b"", "dir/file"),
    ]);
    let report = inspect(Cursor::new(valid.clone()), &Limits::default()).unwrap();
    assert!(report.valid, "{:?}", report.findings);
    assert!(report.complete);
    assert_eq!(report.archive_bytes, valid.len() as u64);
    assert_eq!(report.extraction_plan.len(), 4);
    assert_eq!(
        report.extraction_plan[2].link_target.as_deref(),
        Some("file")
    );
    let chunked = inspect(Chunked(Cursor::new(valid.clone())), &Limits::default()).unwrap();
    assert!(chunked.valid, "{:?}", chunked.findings);

    let pax = pax_record("path", "renamed");
    let mut extended = tar(&[("PaxHeader", b'x', &pax, "")]);
    extended.truncate(extended.len() - 2 * BLOCK);
    extended.extend(tar(&[("old-name", b'0', b"", "")]));
    let report = inspect(Cursor::new(extended), &Limits::default()).unwrap();
    assert!(report.valid, "{:?}", report.findings);
    assert_eq!(report.extraction_plan[0].path, "renamed");

    let sparse = pax_record("GNU.sparse.map", "0,1");
    let mut sparse_archive = tar(&[("PaxHeader", b'x', &sparse, "")]);
    sparse_archive.truncate(sparse_archive.len() - 2 * BLOCK);
    sparse_archive.extend(tar(&[("sparse", b'0', b"x", "")]));
    let report = inspect(Cursor::new(sparse_archive), &Limits::default()).unwrap();
    assert!(!report.valid);
    assert!(has_code(&report, "unsupported_sparse"));

    let attack = tar(&[
        ("../escape", b'0', b"owned", ""),
        ("link", b'2', b"", "../../outside"),
        ("same", b'0', b"one", ""),
        ("same", b'0', b"two", ""),
        ("parent", b'0', b"", ""),
        ("parent/child", b'0', b"", ""),
    ]);

    // The inspection API accepts a reader and has no destination parameter. Keep
    // an on-disk input and sentinel in a disposable project-local directory to
    // check that auditing leaves filesystem contents untouched.
    let temp = TestDir::new();
    let valid_path = temp.0.join("valid.tar");
    fs::write(&valid_path, &valid).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_tar-archive-auditor"))
        .arg(&valid_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let cli_report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli_report["valid"], true);
    assert_eq!(cli_report["extraction_plan"].as_array().unwrap().len(), 4);

    let archive_path = temp.0.join("attack.tar");
    let sentinel_path = temp.0.join("sentinel");
    fs::write(&archive_path, &attack).unwrap();
    fs::write(&sentinel_path, b"keep me").unwrap();
    let before = fs::read_dir(&temp.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    let report = inspect(File::open(&archive_path).unwrap(), &Limits::default()).unwrap();
    assert!(!report.valid);
    assert!(has_code(&report, "unsafe_path"));
    assert!(has_code(&report, "unsafe_link"));
    assert!(has_code(&report, "duplicate_path"));
    assert!(has_code(&report, "parent_conflict"));
    assert!(report.extraction_plan.is_empty());
    assert_eq!(fs::read(&sentinel_path).unwrap(), b"keep me");
    assert_eq!(fs::read(&archive_path).unwrap(), attack);
    let output = Command::new(env!("CARGO_BIN_EXE_tar-archive-auditor"))
        .arg(&archive_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let cli_report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli_report["valid"], false);
    assert_eq!(cli_report["extraction_plan"].as_array().unwrap().len(), 0);
    let after = fs::read_dir(&temp.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(before, after);

    let mut bad_checksum = tar(&[("file", b'0', b"x", "")]);
    bad_checksum[0] ^= 1;
    let report = inspect(Cursor::new(bad_checksum), &Limits::default()).unwrap();
    assert!(has_code(&report, "checksum_mismatch"));

    let mut truncated = tar(&[("file", b'0', b"payload", "")]);
    truncated.truncate(BLOCK + 2);
    let report = inspect(Cursor::new(truncated), &Limits::default()).unwrap();
    assert!(!report.complete);
    assert!(has_code(&report, "truncated_archive"));
    assert!(report.extraction_plan.is_empty());

    let two_entries = tar(&[("one", b'0', b"", ""), ("two", b'0', b"", "")]);
    let report = inspect(
        Cursor::new(two_entries),
        &Limits {
            max_entries: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(has_code(&report, "entry_limit"));

    let oversized = tar(&[("large", b'0', b"123", "")]);
    let report = inspect(
        Cursor::new(oversized),
        &Limits {
            max_expanded_bytes: 2,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(has_code(&report, "expanded_limit"));
    assert!(report.extraction_plan.is_empty());

    let path_limited = tar(&[("a/b", b'0', b"", "")]);
    let report = inspect(
        Cursor::new(path_limited),
        &Limits {
            max_path_depth: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(has_code(&report, "path_limit"));

    let metadata_limited = tar(&[("PaxHeader", b'x', b"oversized metadata", "")]);
    let report = inspect(
        Cursor::new(metadata_limited),
        &Limits {
            max_metadata_bytes: 4,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(has_code(&report, "metadata_limit"));
    assert!(report.extraction_plan.is_empty());

    let archive_limit = tar(&[("small", b'0', b"", "")]);
    let report = inspect(
        Cursor::new(archive_limit),
        &Limits {
            max_archive_bytes: BLOCK as u64,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(has_code(&report, "archive_limit"));
    assert!(report.extraction_plan.is_empty());
}
