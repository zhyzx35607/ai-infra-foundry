# Retrieval Coverage Analyzer

An offline JSONL analyzer for retrieval evaluation runs. It reports per-query recall-at-k, reciprocal rank, evidence-facet coverage, and redundancy, then aggregates deterministic query-cluster gap and baseline-regression rankings. It makes no network or model calls.

Each JSONL line is a tagged record. A query uses `{"type":"query","id":"q1","text":"...","cluster":"...","facets":["..."]}`. Retrieved candidates use `{"type":"passage","query_id":"q1","passage_id":"p1","rank":1}`. Relevance labels use `{"type":"judgment","query_id":"q1","passage_id":"p1","relevant":true}`. Optional baseline recall records use `{"type":"baseline","query_id":"q1","recall_at_k":0.8}`. Query facets name evidence requirements. Each judgment may assign zero or more facets to its passage, and a query facet is covered when a retrieved relevant passage is assigned that facet.

Run `cargo run --manifest-path projects/retrieval-coverage-analyzer/Cargo.toml --offline -- --k 10 projects/retrieval-coverage-analyzer/fixtures/evaluation.jsonl`. Output begins with one JSON report line, followed by a compact text summary. Pass `-` or omit the file to read stdin. Inputs are bounded to 64 MiB total, 1 MiB per line, 100,000 records, 20,000 queries, and 10,000 retrieved passages per query. Redundancy is the fraction of retrieved relevant passages with facet labels that add no new facets within top-k.

For the fixture at k=3, q1 has recall 1, reciprocal rank 1, facet coverage 1, and redundancy 0. q2 has recall 1, reciprocal rank 1/2, facet coverage 1, and redundancy 1/2 because its second relevant result repeats gamma without adding a new facet. The judgment records explicitly map relevant passages to those facets.
