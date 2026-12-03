# Tokenizer asset format

The auditor reads one bounded UTF-8 JSON document containing a vocabulary and
its BPE merge table. No model weights or network access are needed.

```json
{
  "format_version": 1,
  "tokens": [
    {"token": "a", "id": 0},
    {"token": "b", "id": 1},
    {"token": "ab", "id": 2}
  ],
  "merges": [
    {"left": "a", "right": "b", "rank": 0}
  ]
}
```

`format_version` is the integer `1`. `tokens` and `merges` are arrays. Each
token record contains exactly `token` and `id`. A token is a non-empty string
and its ID is an unsigned 32-bit integer. Token strings and IDs must be unique.
Each merge record contains exactly `left`, `right`, and `rank`. Both operands
are non-empty strings, and rank is an unsigned 32-bit integer. Merge pairs and
ranks must be unique. Unknown root fields are rejected.

A merge produces the token string `left + right`. Both operands and the
produced result must exist in the vocabulary. A token with no merge producer is
a base symbol. A merge is reachable when each operand is a base symbol or has
at least one reachable producer at a strictly lower rank. This check follows
producer dependencies transitively, so an earlier merge with a missing operand
does not make its output reachable.

The reader bounds the asset file to 16 MiB, the vocabulary and merge table to
1,000,000 entries each, and each token string to 16 KiB in UTF-8. Malformed
records and limit violations produce bounded diagnostics. Duplicate token
strings, duplicate IDs, duplicate merge pairs, and duplicate ranks have
dedicated finding codes.

## Reference encoder protocol

Reference checks are optional. A fixture file is UTF-8 JSON Lines with one
`{"text":"..."}` object per line. The encoder receives those same lines on
standard input and must emit one response line per request. Each response has
the form `{"ids":[0,1,...]}`. IDs must map unambiguously to vocabulary entries,
and concatenating the corresponding token strings must reproduce the fixture
text exactly.

The encoder command is split using `shlex` and launched directly without a
shell. The fixture file is bounded to 4 MiB, 10,000 records, and 64 KiB of UTF-8
text per record. The encoder has a 10-second timeout and its output is bounded
to 8 MiB by default. A mismatched response, unknown or ambiguous ID, or failed
round trip is reported as an audit finding. The encoder can be a small local
executable or script. It does not have to load model weights or contact a
service.

## Finding codes

Asset-structure findings use these stable codes:

- `ASSET_DUPLICATE_TOKEN` and `ASSET_DUPLICATE_ID` identify duplicate
  vocabulary entries.
- `MERGE_DUPLICATE_PAIR` and `MERGE_RANK_COLLISION` identify conflicting merge
  records.
- `MERGE_LEFT_UNKNOWN`, `MERGE_RIGHT_UNKNOWN`, and `MERGE_RESULT_UNKNOWN`
  identify strings missing from the vocabulary.
- `MERGE_UNREACHABLE` identifies a merge whose operand producer is not at a
  lower rank.
- `ROUND_TRIP_MISMATCH` identifies a fixture whose encoded IDs do not
  reconstruct its text. `REFERENCE_ID_UNKNOWN`, `REFERENCE_ID_AMBIGUOUS`, and
  `REFERENCE_PROTOCOL_ERROR` identify unusable encoder responses.
- `INPUT_MALFORMED`, `INPUT_MALFORMED_RECORD`, and
  `INPUT_DUPLICATE_JSON_KEY` identify invalid input. `INPUT_LIMIT` identifies a
  resource-limit failure. `INPUT_READ_ERROR` identifies an asset read failure.

Findings have `error` or `warning` severity, with errors ranked above warnings.
The JSON report orders findings by severity and stable asset location/code
keys. Each finding includes its code, severity, message, and applicable token,
ID, rank, or fixture evidence. The report also gives vocabulary, merge, and
fixture counts.

The CLI exits with status 0 for a clean audit or warning-only findings, status
1 when the report contains an error finding such as a malformed record or
consistency issue, and status 2 for invalid document structure, resource-limit
failure, or reference encoder execution/protocol failure. With `--json`, fatal
input and reference failures produce a deterministic JSON finding.
