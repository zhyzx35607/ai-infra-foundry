# CPU Tiled Attention with Online Softmax

This package computes dense scaled dot-product attention on the CPU while
visiting key/value blocks incrementally. For each query tile it maintains a
running row maximum, softmax normalizer, and weighted-value accumulator. It
does not allocate the full query-by-key score matrix in the tiled path. This
is an algorithmic reference and benchmark kernel; it makes no GPU
FlashAttention parity claim.

Inputs may be rank-2 arrays `(sequence, feature)` or rank-3 arrays
`(batch, sequence, feature)`. The default scale is `1 / sqrt(key_depth)`.
`key_padding_mask` is boolean, with `True` marking a key as excluded; a mask
of shape `(key_length,)` is shared across the batch, or a `(batch,
key_length)` mask can specify each batch item. Causal masking uses the
top-left convention: query position `i` may see key positions `j <= i`.
Rows with no visible keys return exact zeros.

```python
import numpy as np
from online_attention import dense_attention, tiled_attention

rng = np.random.default_rng(7)
q = rng.standard_normal((37, 32))
k = rng.standard_normal((35, 32))
v = rng.standard_normal((35, 16))

output, stats = tiled_attention(
    q, k, v, query_tile_size=8, key_tile_size=11,
    causal=True, return_stats=True,
)
reference = dense_attention(q, k, v, causal=True)
np.testing.assert_allclose(output, reference, rtol=1e-12, atol=1e-12)
print(stats.peak_score_workspace_shape, stats.peak_score_workspace_bytes)
```

`AllocationStats` reports Q/K/V input bytes, returned output bytes, and the
peak explicit score-buffer shape, element count, and byte count separately.
The tiled implementation reuses one score buffer, so its score workspace is
bounded by `query_tile_size * key_tile_size`; the dense reference reports its
full score matrix. Row vectors and matrix multiplication implementation
internals are outside this logical score-buffer accounting.

From this directory, run the randomized adversarial verification and CPU
benchmark with:

```sh
python -m compileall -q online_attention
python -m unittest discover -s tests
python -m online_attention.verify --seed 731 --cases 80 --dtype float64 --rtol 1e-9 --atol 1e-10
python -m online_attention.benchmark --compare-dense
```

The verifier covers extreme but finite logits, awkward sequence/tile
boundaries, causal and padding mask combinations, fully masked rows, dense
agreement, and tile-bounded score workspace. The benchmark emits JSON timing
and allocation summaries and can generate uneven adversarial workloads with
or without masks.
