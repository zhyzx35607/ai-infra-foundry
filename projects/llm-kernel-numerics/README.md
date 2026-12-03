# LLM kernel numerical-stability analyzer

Deterministic, hardware-independent analysis of declared transformer kernel plans. JSON input uses operations tagged `reduction`, `normalization`, `attention_scores`, or `quantized_tensor`; supported dtypes are `f16`, `bf16`, `f32`, `f64`, `i8`, and `i4`. Optional accumulator defaults to the input dtype. Missing magnitude/cancellation inputs leave affected estimates unknown.

Run with `cargo run --offline --manifest-path projects/llm-kernel-numerics/Cargo.toml -- projects/llm-kernel-numerics/fixtures/transformer.json`.

Reduction order bounds use `gamma(k)=ku/(1-ku)` for `ku<1`: sequential uses `k=n-1`, pairwise/tree use `ceil(log2(n))`. These relative bounds assume the standard floating-point model and do not capture product rounding, compiler reassociation, fused operations, or subnormal behavior. Cancellation ratio approximates condition-number amplification. Overflow assumes terms reach the supplied absolute input bound with aligned signs.

Normalization reports a reduction bound and epsilon against the accumulator normal minimum; variance implementation and flush-to-zero modes vary. Attention assumes each QK term is bounded by `qk_abs_max` and aligned signs; exponent underflow is based on the largest possible score gap after max subtraction. Quantization assumes signed symmetric limits, uniform scale, affine zero point, nearest rounding, and no clipping for its half-step error bound; clipping is reported separately.

Shape element products are checked and capped at 10^12 before estimates. Invalid inputs become bounded findings. Output contains operation findings, reduction-order bounds, and an aggregate summary. Heuristic severity thresholds: low below 1e-3, medium from 1e-3, high from 0.1; missing or unbounded estimates are unknown.
