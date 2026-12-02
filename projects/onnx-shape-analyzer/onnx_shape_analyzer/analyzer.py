"""Shape propagation and memory estimation for common ONNX operators."""

from __future__ import annotations

from math import prod

DTYPE_BYTES = {1: 4, 2: 1, 3: 1, 4: 2, 5: 2, 6: 4, 7: 8, 9: 1, 10: 2, 11: 8, 12: 4, 13: 8}


def analyze(model: dict) -> dict:
    shapes: dict[str, list[int | str | None]] = {}
    dtypes: dict[str, int | None] = {}
    provenance: dict[str, str] = {}
    for name, dims, dtype in model["value_info"]:
        shapes[name], dtypes[name] = dims, dtype
        provenance[name] = "value_info"
    for name, dims, dtype in model["initializers"]:
        shapes[name], dtypes[name] = dims, dtype
        provenance[name] = "initializer"
    diagnostics = []
    unresolved = set()

    def conflict(node, tensor, reason):
        diagnostics.append({"kind": "invalid_shape", "node": node, "tensor": tensor, "message": reason})

    for index, node in enumerate(model["nodes"]):
        op, name = node["op_type"], node["name"] or f"{node['op_type']}#{index}"
        ins, outs, attrs = node["inputs"], node["outputs"], node["attributes"]
        available = [shapes.get(x) if x else None for x in ins]
        result = None
        if op in {"Identity", "Relu", "Sigmoid", "Tanh", "Softmax", "Cast"} and available and available[0] is not None:
            result = list(available[0])
        elif op in {"Add", "Sub", "Mul", "Div", "Pow", "Max", "Min"} and len(available) >= 2 and all(available[:2]):
            left, right = available[:2]
            rank = max(len(left), len(right))
            left = [1] * (rank - len(left)) + left
            right = [1] * (rank - len(right)) + right
            merged = []
            for a, b in zip(left, right):
                if isinstance(a, int) and isinstance(b, int) and a != b and a != 1 and b != 1:
                    conflict(name, outs[0] if outs else "", f"broadcast dimensions {a} and {b} conflict")
                    merged = None
                    break
                merged.append(b if a == 1 else a if b == 1 else a if a == b else None)
            result = merged
        elif op in {"MatMul", "Gemm"} and len(available) >= 2 and available[0] is not None and available[1] is not None:
            left, right = available[:2]
            if len(left) < 2 or len(right) < 2:
                conflict(name, outs[0] if outs else "", "matrix multiplication requires rank at least two")
            elif isinstance(left[-1], int) and isinstance(right[-2], int) and left[-1] != right[-2]:
                conflict(name, outs[0] if outs else "", f"contracting dimensions {left[-1]} and {right[-2]} conflict")
            else:
                result = list(left[:-2]) + [left[-2], right[-1]]
                if op == "Gemm":
                    if attrs.get("transA", 0): result[-2], result[-1] = result[-1], result[-2]
                    if attrs.get("transB", 0): result[-2], result[-1] = result[-1], result[-2]
        elif op == "Transpose" and available and available[0] is not None:
            shape = available[0]
            perm = attrs.get("perm", list(reversed(range(len(shape)))))
            if sorted(perm) != list(range(len(shape))):
                conflict(name, outs[0] if outs else "", "transpose permutation is invalid")
            else:
                result = [shape[i] for i in perm]
        elif op == "Reshape" and len(available) >= 2 and available[0] is not None:
            target = _constant_ints(model, ins[1]) if len(ins) > 1 else None
            if target is not None:
                result = _reshape(available[0], target)
                if result is False:
                    conflict(name, outs[0] if outs else "", "reshape element count or target dimensions are invalid")
                    result = None
        elif op == "Conv" and len(available) >= 2 and available[0] is not None and available[1] is not None:
            x, weight = available[:2]
            if len(x) < 3 or len(weight) != len(x):
                conflict(name, outs[0] if outs else "", "convolution input and weight ranks are incompatible")
            else:
                strides = attrs.get("strides", [1] * (len(x) - 2))
                dilations = attrs.get("dilations", [1] * (len(x) - 2))
                pads = attrs.get("pads", [0] * (2 * (len(x) - 2)))
                kernel = attrs.get("kernel_shape", weight[2:])
                spatial = []
                for axis, size in enumerate(x[2:]):
                    k = kernel[axis]
                    if not isinstance(size, int) or not isinstance(k, int):
                        spatial.append(None)
                    else:
                        numerator = size + pads[axis] + pads[axis + len(kernel)] - dilations[axis] * (k - 1) - 1
                        if numerator < 0:
                            conflict(name, outs[0] if outs else "", "convolution kernel exceeds padded input")
                            spatial = None
                            break
                        spatial.append(numerator // strides[axis] + 1)
                if spatial is not None:
                    result = [x[0], weight[0], *spatial]
        elif op not in {"Constant"}:
            diagnostics.append({"kind": "unsupported", "node": name, "op_type": op})
        if outs:
            for out in outs:
                if result is not None:
                    declared = shapes.get(out)
                    if declared is not None and not _compatible(result, declared):
                        conflict(name, out, f"inferred shape {result} conflicts with declared shape {declared}")
                    shapes[out] = declared if declared is not None else result
                    input_dtype = next((dtypes.get(item) for item in ins if item and dtypes.get(item) is not None), None)
                    dtypes.setdefault(out, input_dtype)
                    provenance[out] = name
                elif out not in shapes:
                    shapes[out] = None
                    unresolved.add(out)

    tensor_report = {}
    peak = 0
    for tensor in sorted(shapes):
        shape = shapes[tensor]
        nbytes = None
        if shape is None or any(not isinstance(dim, int) or dim < 0 for dim in shape):
            unresolved.add(tensor)
        elif dtypes.get(tensor) in DTYPE_BYTES:
            nbytes = prod(shape) * DTYPE_BYTES[dtypes[tensor]]
            if provenance.get(tensor) not in {"value_info", "initializer"}:
                peak = max(peak, nbytes)
        tensor_report[tensor] = {"shape": shape, "dtype": dtypes.get(tensor), "bytes": nbytes, "source": provenance.get(tensor)}
    diagnostics.sort(key=lambda d: (d.get("node", ""), d.get("tensor", ""), d["kind"]))
    return {"tensors": tensor_report, "peak_known_intermediate_bytes": peak,
            "unresolved": sorted(unresolved), "diagnostics": diagnostics}


def _compatible(inferred, declared):
    return len(inferred) == len(declared) and all(a is None or b is None or a == b for a, b in zip(inferred, declared))


def _reshape(source, target):
    output = []
    unknown = None
    for index, dim in enumerate(target):
        if dim == 0:
            if index >= len(source): return False
            output.append(source[index])
        elif dim == -1:
            if unknown is not None: return False
            unknown = index
            output.append(None)
        elif dim < -1:
            return False
        else:
            output.append(dim)
    source_count = prod(source) if all(isinstance(d, int) for d in source) else None
    known_count = prod(d for d in output if d is not None) if all(d is not None for d in output) else None
    if unknown is not None and source_count is not None and known_count:
        if source_count % known_count: return False
        output[unknown] = source_count // known_count
    elif source_count is not None and known_count is not None and source_count != known_count:
        return False
    return output


def _constant_ints(model, name):
    for tensor in model.get("initializers_raw", []):
        if tensor[0] == name:
            return tensor[1]
    return None
