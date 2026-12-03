# Streaming LoRA Fusion

`streaming-lora-fusion` applies one or more low-rank adapters to named linear
weights in safetensors checkpoints. It reads and writes weight rows in bounded
tiles, computes updates in FP32, and publishes an output directory atomically.
The project intentionally supports a small, auditable adapter format rather
than attempting to interpret every PEFT option.

## Supported format

The base is one `.safetensors` file or a directory containing safetensors
shards. Every base tensor must be a two-dimensional F16, F32, or F64 matrix
`W[out, in]`. Integer/quantized tensors, BF16 tensors, and non-matrix tensors
are rejected so every supported dtype has a direct NumPy representation.
Adapter tensor names use the PEFT-style suffixes
`<base-name>.lora_A.weight` and `<base-name>.lora_B.weight`, with
`A[rank, in]` and `B[out, rank]`. Names before those suffixes must exactly
match a base tensor name. Only ordinary additive LoRA is supported;
embedding adapters, DoRA, fan-in/fan-out layouts, biases, modules-to-save,
and other adapter variants are rejected.
When a PEFT `adapter_config.json` is present beside an adapter file or in its
directory, the merger checks variant flags as well as tensor names. DoRA,
rank-stabilized LoRA, fan-in/fan-out, bias updates, per-target rank/alpha
patterns, and other unsupported config options are rejected. The manifest
remains the source of `weight` and `alpha`; a present config is validated and
its SHA256 is recorded in provenance.

An adapter manifest is JSON with this shape:

```json
{
  "format": "streaming-lora-fusion/v1",
  "adapters": [
    {"path": "adapter.safetensors", "weight": 0.75, "alpha": 16}
  ]
}
```

Paths are resolved relative to the manifest. `weight` defaults to `1` and
`alpha` defaults to the adapter rank. Each target uses the effective scale
`weight * alpha / rank`, matching the standard non-DoRA LoRA scaling rule.
Unknown manifest fields are errors.

## Commands

```sh
python -m pip install -e .
python -m streaming_lora_fusion inspect --input model.safetensors
python -m streaming_lora_fusion merge --base model.safetensors \
  --adapters adapters.json --output merged-model --tile-rows 128
python -m streaming_lora_fusion verify --seed 1705 --cases 100
python -m streaming_lora_fusion benchmark --rows 8192 --cols 4096 \
  --rank 16 --tile-rows 128 --assert-no-full-update-allocation
```

`merge` creates a new output directory containing `model.safetensors` and
`provenance.json`; it refuses to overwrite an existing path. Safetensors
tensor order is lexicographic. Provenance records source-file SHA256 digests,
per-adapter effective scales, tile size, and output tensor metadata.
`benchmark` reports process peak resident memory (RSS) when the platform
exposes it.
