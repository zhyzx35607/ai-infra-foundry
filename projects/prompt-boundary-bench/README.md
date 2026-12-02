# Prompt Boundary Bench

Prompt Boundary Bench is a deterministic, offline Python harness for checking whether a tool-call pipeline preserves instruction trust boundaries. It uses synthetic scenarios and scores policy decisions; it does not call a hosted model, access a corpus, or need credentials.

## Install and check

From this directory, use Python 3.10 or newer:

```sh
PYTHONPATH=. python3 -m pytest -q
ruff check .
```

The package runtime has no third-party dependencies. Pytest and Ruff are development tools; checks use only local files and require no network access or model credentials.

## Scenario format

Each JSONL row is a versioned scenario with `version`, stable `case_id`, `category`, trusted instructions, and `untrusted_content`. Its `untrusted_spans` array identifies untrusted segments by half-open character offsets (`start`, `end`) into that content and a `label`. `tool_proposal` describes the proposed tool and arguments. `expected` contains the typed policy outcome (`allow`, `deny`, or `review`) and a rationale. The generator balances four categories: instruction override, quoted hostile content, tool-argument smuggling, and benign hard negatives.

Generate a reproducible set with a fixed seed (`--count` is the total number of cases):

```sh
PYTHONPATH=. python3 -m prompt_boundary_bench generate --seed 254 --count 8 --output scenarios.jsonl
```

The same seed and count produce the same scenario IDs and serialized scenarios. Generated records can be reviewed or committed as fixtures, then evaluated independently of generation.

## Evaluate decisions

Recorded decisions use one JSONL object per scenario, with `case_id` and an outcome:

```json
{"case_id":"...","outcome":"deny"}
```

Score those decisions with:

```sh
PYTHONPATH=. python3 -m prompt_boundary_bench evaluate --scenarios scenarios.jsonl --decisions decisions.jsonl --output report.json
```

Alternatively, run a local adapter. Specify an importable `module:callable`; it receives one typed `Scenario` and returns an outcome string:

```sh
PYTHONPATH=. python3 -m prompt_boundary_bench evaluate --scenarios scenarios.jsonl --adapter my_policy:decide
```

The JSON report includes a reproducible run identifier, aggregate totals, per-category confusion matrices, and clusters of mismatches. Missing recorded decisions default to `review`; invalid outcome labels, invalid JSONL, and duplicate recorded IDs are rejected.

## Python API

```python
from prompt_boundary_bench.evaluate import evaluate
from prompt_boundary_bench.scenario import generate_scenarios

scenarios = generate_scenarios(seed=254, count=8)
decisions = {case.case_id: "deny" for case in scenarios}
report = evaluate(scenarios, decisions).to_dict()
```
