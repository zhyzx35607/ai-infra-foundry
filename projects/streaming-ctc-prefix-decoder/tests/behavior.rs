use std::collections::BTreeMap;
use streaming_ctc_prefix_decoder::{DecoderConfig, LexiconTrie, StreamingDecoder};

fn config(vocabulary_size: usize, blank_id: usize, beam_width: usize) -> DecoderConfig {
    DecoderConfig {
        vocabulary_size,
        blank_id,
        beam_width,
        token_prune: None,
        max_prefix_len: 8,
    }
}

fn log_add(left: f64, right: f64) -> f64 {
    if left == f64::NEG_INFINITY {
        return right;
    }
    if right == f64::NEG_INFINITY {
        return left;
    }
    let high = left.max(right);
    high + ((left - high).exp() + (right - high).exp()).ln()
}

fn log_softmax(logits: &[f64]) -> Vec<f64> {
    let max = logits.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let norm = max
        + logits
            .iter()
            .map(|value| (value - max).exp())
            .sum::<f64>()
            .ln();
    logits.iter().map(|value| value - norm).collect()
}

fn exhaustive(frames: &[Vec<f64>], blank: usize) -> BTreeMap<Vec<usize>, f64> {
    fn visit(
        frame: usize,
        previous: Option<usize>,
        tokens: &mut Vec<usize>,
        score: f64,
        scores: &[Vec<f64>],
        blank: usize,
        output: &mut BTreeMap<Vec<usize>, f64>,
    ) {
        if frame == scores.len() {
            output
                .entry(tokens.clone())
                .and_modify(|value| *value = log_add(*value, score))
                .or_insert(score);
            return;
        }
        for (token, &token_score) in scores[frame].iter().enumerate() {
            let appended = token != blank && previous != Some(token);
            if appended {
                tokens.push(token);
            }
            visit(
                frame + 1,
                Some(token),
                tokens,
                score + token_score,
                scores,
                blank,
                output,
            );
            if appended {
                tokens.pop();
            }
        }
    }

    let log_scores: Vec<_> = frames.iter().map(|frame| log_softmax(frame)).collect();
    let mut output = BTreeMap::new();
    visit(
        0,
        None,
        &mut Vec::new(),
        0.0,
        &log_scores,
        blank,
        &mut output,
    );
    output
}

#[test]
fn exact_beam_matches_path_enumeration_and_collapses_repeats() {
    let two_frames = vec![vec![0.0, 0.0], vec![0.0, 0.0]];
    let mut decoder = StreamingDecoder::new(config(2, 0, 16)).unwrap();
    decoder.push_chunk(&two_frames).unwrap();

    let hypotheses = decoder.hypotheses(16);
    let repeated = hypotheses
        .iter()
        .find(|hypothesis| hypothesis.tokens == [1])
        .unwrap();
    assert!((repeated.score - 0.75_f64.ln()).abs() < 1e-12);
    assert!(hypotheses
        .iter()
        .all(|hypothesis| hypothesis.tokens != [1, 1]));

    let frames = vec![
        vec![0.3, -0.4, 0.7],
        vec![-0.2, 0.8, 0.1],
        vec![0.6, 0.0, -0.3],
        vec![-0.1, 0.2, 0.5],
    ];
    let expected = exhaustive(&frames, 0);
    let mut exact = StreamingDecoder::new(config(3, 0, 256)).unwrap();
    exact.push_chunk(&frames).unwrap();
    let actual = exact.hypotheses(256);
    assert_eq!(actual.len(), expected.len());
    for hypothesis in actual {
        let expected_score = expected.get(&hypothesis.tokens).unwrap();
        assert!((hypothesis.score - expected_score).abs() < 1e-10);
    }
}

#[test]
fn chunking_and_snapshot_restore_preserve_the_stream() {
    let frames = vec![
        vec![0.0, 0.2, -0.4],
        vec![0.3, -0.2, 0.1],
        vec![-0.1, 0.8, 0.0],
        vec![0.4, -0.2, 0.1],
    ];
    let mut whole = StreamingDecoder::new(config(3, 0, 5)).unwrap();
    whole.push_chunk(&frames).unwrap();

    let mut partitioned = StreamingDecoder::new(config(3, 0, 5)).unwrap();
    partitioned.push_chunk(&frames[..1]).unwrap();
    partitioned.push_chunk(&frames[1..3]).unwrap();
    partitioned.push_chunk(&frames[3..]).unwrap();
    assert_eq!(partitioned.hypotheses(5), whole.hypotheses(5));

    let mut restored = StreamingDecoder::new(config(3, 0, 5)).unwrap();
    restored.push_chunk(&frames[..2]).unwrap();
    let snapshot = restored.snapshot();
    let mut resumed = StreamingDecoder::new(config(2, 1, 1)).unwrap();
    resumed.restore(&snapshot).unwrap();
    resumed.push_chunk(&frames[2..]).unwrap();
    assert_eq!(resumed.hypotheses(5), whole.hypotheses(5));
    assert_eq!(resumed.frames_processed(), frames.len());
}

#[test]
fn pruning_is_per_frame_and_prefix_storage_is_bounded() {
    let frames = vec![
        vec![0.0, 0.1, 0.2, -0.3],
        vec![0.2, 0.4, -0.1, 0.3],
        vec![-0.2, 0.0, 0.6, 0.3],
        vec![0.5, -0.2, 0.2, 0.1],
    ];
    let mut one_at_a_time = StreamingDecoder::new(DecoderConfig {
        vocabulary_size: 4,
        blank_id: 0,
        beam_width: 4,
        token_prune: Some(2),
        max_prefix_len: 1,
    })
    .unwrap();
    let expected_counts: Vec<_> = one_at_a_time
        .push_chunk(&frames)
        .unwrap()
        .into_iter()
        .map(|step| step.active_prefixes)
        .collect();

    let mut partitioned = StreamingDecoder::new(DecoderConfig {
        vocabulary_size: 4,
        blank_id: 0,
        beam_width: 4,
        token_prune: Some(2),
        max_prefix_len: 1,
    })
    .unwrap();
    let mut actual_counts = Vec::new();
    for frame in &frames {
        actual_counts.extend(
            partitioned
                .push_chunk(std::slice::from_ref(frame))
                .unwrap()
                .into_iter()
                .map(|step| step.active_prefixes),
        );
    }
    assert_eq!(actual_counts, expected_counts);
    assert_eq!(partitioned.hypotheses(4), one_at_a_time.hypotheses(4));
    assert!(partitioned
        .hypotheses(4)
        .iter()
        .all(|hypothesis| hypothesis.tokens.len() <= 1));
}

#[test]
fn invalid_logits_do_not_advance_and_impossible_frame_empties_the_beam() {
    let mut decoder = StreamingDecoder::new(config(3, 0, 4)).unwrap();
    assert!(decoder.push_frame(&[1.0, 2.0]).is_err());
    assert!(decoder.push_frame(&[f64::NAN, 0.0, 1.0]).is_err());
    assert!(decoder.push_frame(&[f64::INFINITY, 0.0, 1.0]).is_err());
    assert_eq!(decoder.frames_processed(), 0);
    assert_eq!(decoder.active_prefixes(), 1);

    let step = decoder.push_frame(&[f64::NEG_INFINITY; 3]).unwrap();
    assert!(step.impossible_frame);
    assert_eq!(step.active_prefixes, 0);
    assert_eq!(decoder.frames_processed(), 1);
    assert!(decoder.hypotheses(4).is_empty());
}

#[test]
fn reset_restores_the_initial_stream_state_and_keeps_it_usable() {
    let mut decoder = StreamingDecoder::new(config(3, 0, 4)).unwrap();
    decoder.push_frame(&[0.0, 1.0, -0.5]).unwrap();
    assert_eq!(decoder.frames_processed(), 1);

    decoder.reset();
    assert_eq!(decoder.frames_processed(), 0);
    assert_eq!(decoder.active_prefixes(), 1);
    let initial = decoder.hypotheses(4);
    assert_eq!(initial.len(), 1);
    assert!(initial[0].tokens.is_empty());
    assert_eq!(initial[0].score, 0.0);

    let step = decoder.push_frame(&[0.0, 1.0, -0.5]).unwrap();
    assert_eq!(step.frame_index, 0);
    assert!(!step.impossible_frame);
    assert_eq!(decoder.frames_processed(), 1);
    assert!(decoder.active_prefixes() > 0);
}

#[test]
fn lexicon_edges_constrain_and_add_their_score() {
    let mut trie = LexiconTrie::new();
    trie.add_transition(&[], 1, 0.75).unwrap();
    let mut decoder = StreamingDecoder::with_lexicon(config(3, 0, 8), trie).unwrap();
    decoder.push_frame(&[-2.0, 0.0, 1.0]).unwrap();

    let hypotheses = decoder.hypotheses(8);
    assert!(hypotheses
        .iter()
        .any(|hypothesis| hypothesis.tokens.is_empty()));
    assert!(hypotheses.iter().any(|hypothesis| hypothesis.tokens == [1]));
    assert!(hypotheses.iter().all(|hypothesis| hypothesis.tokens != [2]));
    let score = hypotheses
        .iter()
        .find(|hypothesis| hypothesis.tokens == [1])
        .unwrap()
        .score;
    let log_normalizer = ((-2.0_f64).exp() + 1.0 + 1.0_f64.exp()).ln();
    assert!((score - (0.0 - log_normalizer + 0.75)).abs() < 1e-12);
}
