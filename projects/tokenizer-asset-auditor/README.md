# Tokenizer Asset Auditor

An offline checker for vocabulary and BPE merge-table assets. It validates
token IDs and merge references, reports rank collisions and unreachable
merges, and can compare bounded text fixtures with a supplied reference
encoder.

## Run

From this directory, audit an asset and print the human-readable summary:

```sh
python3 -m tokenizer_asset_auditor.cli fixtures/valid.json
```

Use `--json` for deterministic JSON output suitable for build checks:

```sh
python3 -m tokenizer_asset_auditor.cli fixtures/valid.json --json
```

To compare a local encoder against fixtures, pass both options. The command is
parsed as an argument vector with `shlex` and is never run through a shell.

```sh
python3 -m tokenizer_asset_auditor.cli fixtures/valid.json \
  --fixtures fixtures/roundtrip.jsonl \
  --reference-encoder 'python3 /path/to/reference_encoder.py' --json
```

The encoder reads JSON Lines requests from standard input, each shaped as
`{"text":"..."}`, and writes one `{"ids":[...]}` response per line. See
[FORMAT.md](FORMAT.md) for the input contract, bounds, checks, and finding
codes.

## Fixtures

`fixtures/valid.json` is a small consistent vocabulary and merge table.
`fixtures/unreachable.json` has a merge that consumes a result produced at a
later rank, while `fixtures/unreachable-transitive.json` covers an unreachable
producer dependency. Other fixtures exercise unknown operands or results,
rank collisions, duplicate assets, malformed records, and a file that exceeds
a lowered byte limit. `fixtures/roundtrip.jsonl` contains bounded encoder
inputs for the valid asset.

The auditor does not download tokenizer assets, initialize model weights, or
require an online reference service.

## Verify

Run the project tests and strict offline lint checks from this directory:

```sh
python3 -m pytest
ruff check tokenizer_asset_auditor tests
ruff format --check tokenizer_asset_auditor tests
```
