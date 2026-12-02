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
