# Tokenizer Differential Lab

Compare two tokenizer versions over a bounded JSONL corpus. The program starts each adapter once, streams records to both processes, and emits one finding per input record followed by a deterministic aggregate summary.

## Adapter contract v1

Each adapter is an executable that reads one JSON object per stdin line and writes exactly one JSON object per stdout line. Standard error is available for diagnostics. The input shape is `{"version":1,"id":"record-id","text":"text to tokenize"}`. The response shape is `{"version":1,"tokens":[{"id":123,"start":0,"end":4,"special":false}]}`. Token offsets are half-open UTF-8 byte offsets into the original text. Tokens must be in sequence order. `special` may be omitted when false. An adapter must flush its response for every request and exit when stdin closes. A malformed response, unsupported version, or early process exit fails the comparison.

The executable can wrap a tokenizer library or invoke a tokenizer service client. The contract lets the analyzer remain independent of tokenizer-specific APIs and vocabulary formats.

## Usage

```sh
cargo run --manifest-path Cargo.toml -- compare \
  --reference old-tokenizer python3 fixtures/reference.py \
  --candidate new-tokenizer python3 fixtures/candidate.py \
  --input fixtures/corpus.jsonl --max-records 100000 --max-bytes 67108864
```

Use `--input -` or omit `--input` to read the corpus from stdin. `--summary-only` emits only the final aggregate line. Record and byte limits are positive and enforced while reading. The byte limit includes blank lines and newline terminators. Reaching the record limit is accepted only at end of input.

Each finding includes the first differing token index, all differing token pairs or unmatched tokens, changed ID/offset/special counts, token-count delta, and offset validity for each implementation. The summary includes corpus-wide totals and a sorted histogram of first-divergence indexes. JSON object fields and histogram keys are serialized deterministically.

## Verification

```sh
cargo test --manifest-path Cargo.toml
cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings
```

The checked-in fixture adapters model a stable tokenizer and a revision with a token-ID change plus a special-token handling change.
