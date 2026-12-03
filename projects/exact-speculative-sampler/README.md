# Exact Speculative Sampler

A dependency-light Python implementation of probability-correct speculative decoding. It accepts draft tokens, their proposal distributions, and target distributions as input. It does not download models, run inference, or require inference-service credentials.

For a proposed token `x` at position `i`, the sampler accepts with probability `min(1, p_i(x) / q_i(x))`. On rejection it samples from the normalized residual `max(p_i - q_i, 0)`. If all draft tokens are accepted, it samples one target bonus token. A target row therefore supplies one target distribution per draft token and one additional distribution for the bonus position.

## Library API

Install with `python -m pip install .`, then call `sample_batch`:

```python
import random

from exact_speculative_sampler import sample_batch

result = sample_batch(
    draft_tokens=[["A"]],
    draft_distributions=[[{"A": 0.5, "B": 0.5}]],
    target_distributions=[
        [{"A": 0.25, "B": 0.75}, {"A": 1.0}],
    ],
    random_source=random.Random(132),
)
print(result.results[0].emitted_tokens)
```

Each target row must have `draft_length + 1` distributions, including the bonus position even when the realized path rejects earlier. Draft and target distributions must be finite, nonnegative, positive-mass mappings whose probabilities sum to one within `1e-8`. Drafted tokens must have positive probability under their q distribution. Target and draft supports may differ. Token labels must be hashable and cannot be `None`, which is reserved to mean that EOS handling is disabled.

The result reports the accepted prefix, replacement or bonus token, random draws consumed, target distribution positions used by the realized path, and EOS termination. A callable, an object exposing `random()` such as `random.Random`, or an iterable of uniform draws can be injected. A reached draft token consumes one acceptance draw. Rejection consumes a residual draw, while an all-accepted path consumes a bonus draw.

## CLI

Run `python scripts/sample.py --seed 132 input.json` or pipe JSON to `python scripts/sample.py --seed 132`. JSON token labels are strings. Input shape:

```json
{
  "eos_token": "EOS",
  "examples": [
    {
      "draft_tokens": ["A"],
      "draft_distributions": [{"A": 0.5, "B": 0.5}],
      "target_distributions": [{"A": 0.25, "B": 0.75}, {"A": 1.0}]
    }
  ]
}
```

`python -m exact_speculative_sampler` is also available after installation or with `PYTHONPATH=src`.

## Verification and benchmark

From this directory:

```sh
python -m compileall -q src scripts
python scripts/verify.py --enumerate-vocab 3 --draft-length 3 --seed 132
python scripts/benchmark.py --samples 200000 --seed 132 --max-frequency-error 0.01
```

The verifier exhaustively enumerates small draft and target outcomes against the exact finite-state distribution. The benchmark compares empirical output frequencies with that oracle and reports acceptance and emitted tokens per simulated target verification call. Each example is one supplied-distribution verification round. No model target call is made by this package.
