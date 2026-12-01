use tokenizer_bpe_rs::{seeded_corpus, train};

#[test]
fn seeded_training_and_encoded_sequences_are_reproducible() {
    let corpus = seeded_corpus(8675309, 200, 80);
    let first = train(&corpus, 280, 2);
    let second = train(&corpus, 280, 2);
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    let first_sequences: Vec<Vec<u32>> = corpus.iter().map(|line| first.encode(line)).collect();
    let second_sequences: Vec<Vec<u32>> = corpus.iter().map(|line| second.encode(line)).collect();
    assert_eq!(first_sequences, second_sequences);
}
