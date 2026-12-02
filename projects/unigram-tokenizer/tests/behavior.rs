use std::io::Cursor;
use unigram_tokenizer::{read_corpus, train, CorpusLimits, TrainConfig};

#[test]
fn training_is_deterministic_and_encoding_reports_valid_offsets() {
    let corpus = vec![
        "banana bandana".to_string(),
        "banana".to_string(),
        "band".to_string(),
    ];
    let config = TrainConfig {
        min_vocab: 1,
        max_vocab: 40,
        max_token_chars: 6,
        min_frequency: 1,
        prune_fraction: 0.2,
    };
    let first = train(&corpus, config).unwrap();
    let second = train(&corpus, config).unwrap();
    assert!(first.tokens.len() <= config.max_vocab);
    assert_eq!(first.fingerprint(), second.fingerprint());
    let input = "BaNaNa";
    let encoded = first.encode(input, 3).unwrap();
    assert!(!encoded.token_ids.is_empty());
    assert_eq!(encoded.segments.first().unwrap().start, 0);
    assert_eq!(encoded.segments.last().unwrap().end, input.len());
    assert!(encoded
        .segments
        .iter()
        .all(|segment| segment.start < segment.end && segment.end <= input.len()));
    assert!(encoded.segments.iter().all(
        |segment| input.is_char_boundary(segment.start) && input.is_char_boundary(segment.end)
    ));
    assert!(encoded
        .segments
        .iter()
        .all(|segment| !segment.alternatives.is_empty()));
}

#[test]
fn corpus_reader_enforces_bounds_and_normalizes() {
    let source = "{\"text\":\"ＡBC\"}\n{\"text\":\"Word\"}\n".as_bytes();
    let limits = CorpusLimits {
        max_bytes: 128,
        max_records: 2,
        max_line_bytes: 64,
    };
    let corpus = read_corpus(Cursor::new(source), limits).unwrap();
    assert_eq!(corpus, vec!["abc", "word"]);
    let limited = CorpusLimits {
        max_records: 1,
        ..limits
    };
    assert!(read_corpus(Cursor::new(source), limited).is_err());
    let unicode_model = train(
        &["ＡBC".to_string()],
        TrainConfig {
            min_vocab: 1,
            max_vocab: 8,
            max_token_chars: 3,
            min_frequency: 1,
            prune_fraction: 0.2,
        },
    )
    .unwrap();
    let unicode_encoding = unicode_model.encode("ＡBC", 2).unwrap();
    assert!(unicode_encoding
        .segments
        .iter()
        .all(|segment| "ＡBC".is_char_boundary(segment.start)
            && "ＡBC".is_char_boundary(segment.end)));
    assert_eq!(unicode_encoding.segments.first().unwrap().start, 0);
    assert_eq!(unicode_encoding.segments.last().unwrap().end, "ＡBC".len());
}
