use corpus_dedup_engine::{deduplicate, Options, ShingleMode};
use std::io::Cursor;

fn opts(dir: &std::path::Path) -> Options {
    Options {
        temp_dir: dir.into(),
        min_hashes: 32,
        bands: 8,
        seed: 17,
        ..Options::default()
    }
}
#[test]
fn exact_and_near_candidates_are_stable() {
    let dir = tempfile::tempdir().unwrap();
    let input=b"{\"text\":\"red green blue yellow\"}\n{\"text\":\"red green blue yellow\"}\n{\"text\":\"red green blue orange\"}\n{\"text\":\"unrelated words go here\"}\n";
    let a = deduplicate(Cursor::new(input), &opts(dir.path())).unwrap();
    let b = deduplicate(Cursor::new(input), &opts(dir.path())).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.stats.input_records, 4);
    assert_eq!(a.stats.unique_records, 3);
    assert_eq!(a.stats.duplicate_records, 1);
    assert!(a.stats.candidate_pairs >= 1);
    assert_eq!(a.clusters[0].members, vec![0, 1]);
}
#[test]
fn empty_records_and_character_shingles_work() {
    let dir = tempfile::tempdir().unwrap();
    let input = b"{\"text\":\"\"}\n{\"text\":\"\"}\n{\"text\":\"abcd\"}\n{\"text\":\"abcd\"}\n";
    let options = Options {
        shingle_mode: ShingleMode::Characters,
        shingle_size: 2,
        min_similarity: 0.5,
        ..opts(dir.path())
    };
    let result = deduplicate(Cursor::new(input), &options).unwrap();
    assert_eq!(result.stats.duplicate_records, 2);
    assert_eq!(result.clusters.len(), 2);
}
#[test]
fn rejects_oversized_records_and_unbounded_index_growth() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = opts(dir.path());
    options.max_record_bytes = 8;
    assert!(deduplicate(Cursor::new(b"{\"text\":\"oversized\"}\n"), &options).is_err());
    options.max_record_bytes = 1000;
    options.memory_limit_bytes = 256;
    assert!(deduplicate(
        Cursor::new(b"{\"text\":\"one two three four\"}\n"),
        &options
    )
    .is_err());
}

#[test]
fn seeded_hashing_and_exact_counts_are_repeatable() {
    let dir = tempfile::tempdir().unwrap();
    let input = b"{\"text\":\"alpha beta gamma\"}\n{\"text\":\"alpha beta gamma\"}\n{\"text\":\"alpha beta delta\"}\n";
    let first = deduplicate(Cursor::new(input), &opts(dir.path())).unwrap();
    let second = deduplicate(Cursor::new(input), &opts(dir.path())).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.stats.unique_records, 2);
    assert_eq!(first.stats.duplicate_records, 1);
    assert!(first.clusters.iter().any(|c| c.members == vec![0, 1]
        && c.evidence[0].exact
        && c.evidence[0].similarity == 1.0));
}

#[test]
fn bounded_reader_rejects_a_line_without_buffering_its_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = opts(dir.path());
    options.max_record_bytes = 32;
    let input = format!("{{\"text\":\"{}\"}}\n", "x".repeat(10_000));
    let error = deduplicate(Cursor::new(input), &options).unwrap_err();
    assert!(matches!(
        error,
        corpus_dedup_engine::DedupError::Oversized { .. }
    ));
}

#[test]
fn canonical_whitespace_controls_exact_fingerprints() {
    let dir = tempfile::tempdir().unwrap();
    let input =
        "{\"text\":\"  alpha\\t beta\\ngamma  \"}\n{\"text\":\"alpha beta gamma\"}\n".as_bytes();
    let result = deduplicate(Cursor::new(input), &opts(dir.path())).unwrap();

    assert_eq!(result.stats.input_records, 2);
    assert_eq!(result.stats.unique_records, 1);
    assert_eq!(result.stats.duplicate_records, 1);
    assert_eq!(result.clusters[0].members, vec![0, 1]);
    assert!(result.clusters[0].evidence[0].exact);
    assert_eq!(result.clusters[0].representative_text, "alpha beta gamma");
}

#[test]
fn near_duplicate_cluster_reports_verified_similarity() {
    let dir = tempfile::tempdir().unwrap();
    let left = (0..40)
        .map(|i| format!("token{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut right_tokens = (0..40).map(|i| format!("token{i}")).collect::<Vec<_>>();
    right_tokens[39] = "different".into();
    let right = right_tokens.join(" ");
    let input = format!("{{\"text\":\"{left}\"}}\n{{\"text\":\"{right}\"}}\n");
    let options = Options {
        shingle_size: 2,
        min_similarity: 0.8,
        ..opts(dir.path())
    };

    let result = deduplicate(Cursor::new(input), &options).unwrap();
    assert_eq!(result.stats.unique_records, 2);
    assert_eq!(result.stats.duplicate_records, 0);
    assert_eq!(result.clusters.len(), 1);
    assert_eq!(result.clusters[0].members, vec![0, 1]);
    let evidence = &result.clusters[0].evidence[0];
    assert_eq!((evidence.left_record_id, evidence.right_record_id), (0, 1));
    assert!(!evidence.exact);
    assert!((evidence.similarity - 0.95).abs() < 1e-12);
}

#[test]
fn transitive_cluster_evidence_contains_only_verified_edges() {
    let dir = tempfile::tempdir().unwrap();
    let common = (0..16).map(|i| format!("common{i}")).collect::<Vec<_>>();
    let record = |tail: &[&str]| {
        common
            .iter()
            .map(String::as_str)
            .chain(tail.iter().copied())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let a = record(&["a", "b", "c", "d"]);
    let b = record(&["a", "b", "x", "y"]);
    let c = record(&["x", "y", "z", "w"]);
    let input = format!("{{\"text\":\"{a}\"}}\n{{\"text\":\"{b}\"}}\n{{\"text\":\"{c}\"}}\n");
    let options = Options {
        shingle_size: 1,
        min_similarity: 0.8,
        min_hashes: 64,
        bands: 32,
        seed: 29,
        ..opts(dir.path())
    };

    let result = deduplicate(Cursor::new(input), &options).unwrap();
    assert_eq!(result.clusters.len(), 1);
    let cluster = &result.clusters[0];
    assert_eq!(cluster.members, vec![0, 1, 2]);
    let edges = cluster
        .evidence
        .iter()
        .map(|edge| (edge.left_record_id, edge.right_record_id))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(edges, [(0, 1), (1, 2)].into_iter().collect());
    assert!(cluster
        .evidence
        .iter()
        .all(|edge| { edge.similarity >= options.min_similarity && !edge.exact }));
}

#[test]
fn malformed_json_and_missing_text_field_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    assert!(deduplicate(Cursor::new(b"{\"text\":\n"), &opts(dir.path())).is_err());
    assert!(deduplicate(Cursor::new(b"{\"other\":\"value\"}\n"), &opts(dir.path())).is_err());
}

#[test]
fn nested_field_path_skips_unselected_json_values() {
    let dir = tempfile::tempdir().unwrap();
    let input = b"{\"unused\":[{\"payload\":[1,2,3]},false],\"payload\":{\"text\":\"alpha beta gamma\"}}\n{\"payload\":{\"text\":\"alpha beta gamma\"}}\n";
    let options = Options {
        text_field: "payload.text".into(),
        ..opts(dir.path())
    };

    let result = deduplicate(Cursor::new(input), &options).unwrap();
    assert_eq!(result.stats.unique_records, 1);
    assert_eq!(result.stats.duplicate_records, 1);
    assert_eq!(result.clusters[0].members, vec![0, 1]);
}
