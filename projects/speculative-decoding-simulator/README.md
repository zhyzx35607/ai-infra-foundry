# Speculative Decoding Acceptance Simulator

A deterministic, synthetic simulator for draft-and-verify decoding. It samples categorical draft and target distributions, applies the standard token acceptance probability `min(1, p(token) / q(token))`, and samples a correction from the normalized positive residual `max(p - q, 0)` after rejection. A round produces all accepted draft tokens plus one corrected token, or one bonus target token when every proposal is accepted.

The cost model charges draft work for the configured draft length, one verification cost per round, and fallback work after a rejection. Baseline throughput charges target verification cost for every output token. Costs are arbitrary relative units, so sweep comparisons are meaningful when supplied costs represent the system being modeled.

Run from this directory:

```sh
python3 -m unittest discover -s tests -v
python3 -m specdecode.cli --target-peak 0.6 --draft-peak 0.5 --draft-lengths 1 2 4 8 --seed 17
ruff check .
```

The CLI writes CSV to standard output. `--target-peak` and `--draft-peak` define distributions where token zero has the peak probability and the remainder is uniform. For arbitrary categorical distributions, construct `Distribution` in Python.
