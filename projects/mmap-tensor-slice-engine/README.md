# Memory-Mapped Safetensors Slice Engine

`tensor_slice` inspects local safetensors checkpoints and streams explicit rectangular selections from dense row-major tensors. It parses a bounded header, validates tensor shapes and byte ranges, then accesses selected data through a read-only memory map. Slice chunks honor a caller-selected working-memory budget.

The package uses only the Python standard library. It does not download checkpoints or require a GPU.

## Install and verify

From this directory, run:

```sh
python -m compileall -q tensor_slice
python -m unittest discover -s tests
python -m tensor_slice.verify --seed 731 --cases 100 --working-set-bytes 65536
```

## Commands

List tensors in a checkpoint:

```sh
python -m tensor_slice inspect checkpoint.safetensors
```

Extract a half-open rectangular region. Bounds are specified in axis order as `START:STOP` and must fit the tensor shape.

```sh
python -m tensor_slice extract checkpoint.safetensors weights output.safetensors \
  --slice 0:8,16:32 --working-set-bytes 65536
```

Reduce a selected region:

```sh
python -m tensor_slice reduce checkpoint.safetensors weights \
  --slice 0:8,16:32 --operation mean --working-set-bytes 65536
```

Generate a small deterministic checkpoint for local inspection:

```sh
python -m tensor_slice generate sample.safetensors --seed 731
```

Each slice command reports selected payload bytes, bytes read from the mapped file, and observed chunk sizes. Reduction output includes the scalar result. Output checkpoints are written atomically.

## Python API

```python
from tensor_slice.reader import MappedSafetensors
from tensor_slice.plan import plan_slice, iter_slice_chunks

with MappedSafetensors("checkpoint.safetensors") as checkpoint:
    info = checkpoint.tensors["weights"]
    plan = plan_slice(info, ((0, 8), (16, 32)))
    chunks = iter_slice_chunks(checkpoint, plan, working_set_bytes=65536)
    selected_payload = b"".join(chunks)
```

The iterator is intended for streaming consumers. Joining chunks, as above, materializes the selection and is appropriate only when that selection fits the caller's memory budget. The reader supports dense numeric safetensors dtypes documented by `tensor_slice.reader`; cast and reduction dtype support is documented by `tensor_slice.ops`.
