# Tokenizer audit interchange format

The auditor reads UTF-8 JSON documents. Each document describes one tokenizer
revision. The format intentionally records tokenizer semantics alongside the
vocabulary so that a missing normalization declaration is distinguishable
from a declaration that the tokenizer performs no normalization.

```json
{
  "format_version": 1,
  "tokens": [
    {"token": "hello", "id": 0},
    {"token": "<unk>", "id": 1}
  ],
  "merges": [
    {"left": "h", "right": "e", "rank": 0},
    {"left": "he", "right": "l", "rank": 1}
  ],
  "normalization": {
    "unicode_form": "NFC",
    "lowercase": false,
    "strip_accents": false
  },
  "special_tokens": {
    "unk": {"token": "<unk>", "id": 1}
  }
}
```

`format_version` must be the integer `1`. `tokens` is required and contains
unique token strings and unique non-negative integer IDs. `merges` is optional
and defaults to an empty list. Each merge has two non-empty strings and a
unique non-negative integer rank. The pair `(left, right)` identifies the
merge, while rank is its priority. Merge-table order in the JSON is irrelevant.

`normalization` is optional. If present, it must declare `unicode_form` as one
of `NFC`, `NFD`, `NFKC`, `NFKD`, or `none`, plus boolean `lowercase` and
`strip_accents` fields. An omitted object or omitted required member is unknown
metadata. `special_tokens` is optional and maps role names to `{token, id}`
records. Both fields must agree with the corresponding vocabulary entry.
Missing normalization or special-token metadata is reported as indeterminate,
not as proof of compatibility.

Readers reject malformed JSON, unsupported versions, duplicate tokens or IDs,
invalid merge records, and documents exceeding the configured vocabulary
limit. Parsing is bounded by the reader's byte and item limits.

## CLI and report

Run `python3 auditor.py OLD.json NEW.json`. The command compares the first
revision as the baseline with the second as the candidate. `--json` emits the
machine-readable report to standard output. `--max-tokens N` sets the maximum
number of vocabulary entries accepted per input. Findings are sorted by
category and stable token/rank keys so identical inputs produce byte-stable
JSON output.

Each finding has a category, severity (`breaking`, `warning`, or `indeterminate`),
a concise message, and applicable token strings, IDs, or merge records. ID
reassignment and removed tokens are breaking for cached token-ID data. Added
tokens are informational warnings because old token IDs remain intact. Changed
merge priorities are warnings because segmentation may change. Different
declared normalization or special-token mappings are breaking. Missing
normalization or special-token declarations produce indeterminate findings.
The top-level report includes the two revision labels, aggregate compatibility
severity, and the ordered findings array. Invalid input exits nonzero and
reports a bounded, actionable error on standard error.
