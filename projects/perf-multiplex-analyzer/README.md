# Linux perf Event Multiplexing Accuracy Analyzer

Analyze bounded JSON Lines records of Linux `perf` event readings and rank events by estimated scaling impact. The analyzer is offline and uses only Python's standard library.

Each line is one event reading with exactly the needed fields (extra JSON fields are ignored):

```json
{"group":"cpu","event":"cycles","count":1234,"enabled":1000000,"running":250000,"width":48}
```

`count` is the unsigned raw counter value at the end of the interval. For repeated `group`/`event` records, deltas use the declared counter width and modular subtraction, so a single wrap is handled naturally. `enabled` and `running` are nanoseconds for that interval. Estimates use `delta * enabled / running`, rounded to nearest integer. A zero running duration contributes no estimate and is flagged; `running > enabled`, malformed records, width changes, and partial scheduling are diagnosed or marked uncertain.

The parser limits each line to 64 KiB, total records to one million, names to 256 characters, counter widths to 1–64 bits, and accepts only nonnegative integer counts and durations.

Run `python3 -m perf_multiplex.cli samples.jsonl` or pipe JSONL to `python3 -m perf_multiplex.cli`. Output is deterministic JSON with per-event and per-group running ratios, uncertainty flags, diagnostics, and events ordered by estimated scaling impact.

## Verification

```sh
PYTHONPATH=. python3 -m unittest discover -s tests -v
python3 -m compileall -q perf_multiplex tests
```
