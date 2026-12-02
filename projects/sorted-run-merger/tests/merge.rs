use sorted_run_merger::{merge_runs, read_run, write_run, MergeError, MergeOptions, Record};
use std::fs::OpenOptions;
use std::io::Write;

fn record(key: &str, value: &str, tombstone: bool) -> Record {
    Record {
        key: key.as_bytes().to_vec(),
        value: value.as_bytes().to_vec(),
        tombstone,
    }
}

#[test]
fn seeded_merge_matches_reference_with_ties_and_tombstones() {
    let dir = tempfile::tempdir().unwrap();
    let mut seed = 0x348_u64;
    let mut runs = vec![Vec::new(); 7];
    let run_count = runs.len();
    for idx in 0..350 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let key = format!("k{:02}", (seed >> 32) % 19);
        let value = format!("value-{idx}");
        let tombstone = idx % 13 == 0;
        runs[idx % run_count].push(record(&key, &value, tombstone));
    }
    for run in &mut runs {
        run.sort_by(|a, b| a.key.cmp(&b.key));
    }
    let paths: Vec<_> = runs
        .iter()
        .enumerate()
        .map(|(index, records)| {
            let path = dir.path().join(format!("run-{index}"));
            write_run(&path, "schema=bytes-v1", records).unwrap();
            path
        })
        .collect();
    let output = dir.path().join("merged");
    let stats = merge_runs(
        &paths,
        &output,
        &MergeOptions {
            memory_limit_bytes: 7 * 32,
            max_frame_bytes: 1024,
            suppress_tombstones: true,
        },
    )
    .unwrap();

    let mut reference: Vec<_> = runs
        .into_iter()
        .enumerate()
        .flat_map(|(run_index, run)| {
            run.into_iter()
                .enumerate()
                .map(move |(sequence, item)| ((item.key.clone(), run_index, sequence), item))
        })
        .collect();
    reference.sort_by(|a, b| a.0.cmp(&b.0));
    let expected: Vec<_> = reference
        .into_iter()
        .map(|(_, item)| item)
        .filter(|item| !item.tombstone)
        .collect();
    let (metadata, actual) = read_run(&output).unwrap();
    assert_eq!(metadata, "schema=bytes-v1");
    assert_eq!(actual, expected);
    assert_eq!(stats.input_records, 350);
    assert_eq!(stats.output_records, expected.len() as u64);
    assert_eq!(stats.peak_buffered_records, 7);
}

#[test]
fn malformed_order_truncation_and_metadata_never_publish() {
    let dir = tempfile::tempdir().unwrap();
    let bad_order = dir.path().join("bad-order");
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&bad_order)
        .unwrap();
    file.write_all(b"SKWRUN01\x01\x00\x00\x00x").unwrap();
    // A structurally valid pair of frames in descending order.
    for item in [record("z", "1", false), record("a", "2", false)] {
        let payload_len = 9 + item.key.len() + item.value.len();
        file.write_all(&(payload_len as u32).to_le_bytes()).unwrap();
        file.write_all(&(item.key.len() as u32).to_le_bytes())
            .unwrap();
        file.write_all(&(item.value.len() as u32).to_le_bytes())
            .unwrap();
        file.write_all(&[0]).unwrap();
        file.write_all(&item.key).unwrap();
        file.write_all(&item.value).unwrap();
    }
    let valid = dir.path().join("valid");
    write_run(&valid, "schema=bytes-v1", &[record("a", "ok", false)]).unwrap();
    let output = dir.path().join("out");
    std::fs::write(&output, b"old output").unwrap();
    let options = MergeOptions {
        memory_limit_bytes: 64,
        max_frame_bytes: 1024,
        suppress_tombstones: false,
    };
    assert!(merge_runs([&bad_order], &output, &options).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"old output");

    let truncated = dir.path().join("truncated");
    std::fs::write(&truncated, b"SKWRUN01\x01\x00\x00\x00x\x0a\x00").unwrap();
    assert!(merge_runs([&truncated], &output, &options).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"old output");

    let incompatible = dir.path().join("incompatible");
    write_run(&incompatible, "schema=bytes-v2", &[record("b", "v", false)]).unwrap();
    assert!(
        matches!(merge_runs([&valid, &incompatible], &output, &options), Err(MergeError::Invalid(message)) if message.contains("metadata"))
    );
    assert_eq!(std::fs::read(&output).unwrap(), b"old output");
}
