import json
from pathlib import Path

import numpy as np
from safetensors.numpy import save_file
from safetensors import safe_open

from streaming_lora_fusion.cli import main


def test_merge_multiple_adapters_publishes_sorted_weights_and_provenance(tmp_path: Path) -> None:
    base_path = tmp_path / "base.safetensors"
    base = {
        "z.weight": np.arange(8, dtype=np.float32).reshape(4, 2),
        "a.weight": np.full((3, 2), 0.5, dtype=np.float32),
    }
    save_file(base, str(base_path))

    adapters = []
    expected = {name: value.copy() for name, value in base.items()}
    adapter_specs = [
        ("first", 0.75, 2.0, 0.5),
        ("second", -0.25, 3.0, -0.75),
    ]
    for name, weight, alpha, factor_scale in adapter_specs:
        path = tmp_path / f"{name}.safetensors"
        # Both factors are nontrivial and each adapter has its own rank.
        a = np.array([[factor_scale, 0.2], [-0.1, factor_scale]], dtype=np.float32)
        b = np.array(
            [[0.2, factor_scale], [-0.3, 0.1], [factor_scale, 0.4], [0.5, -0.2]],
            dtype=np.float32,
        )
        save_file({"z.weight.lora_A.weight": a, "z.weight.lora_B.weight": b}, str(path))
        adapters.append({"name": name, "path": path.name, "weight": weight, "alpha": alpha})
        expected["z.weight"] += np.float32(weight * alpha / a.shape[0]) * (b @ a)

    manifest = tmp_path / "adapters.json"
    manifest.write_text(
        json.dumps({"format": "streaming-lora-fusion/v1", "adapters": adapters}),
        encoding="utf-8",
    )
    output = tmp_path / "merged"
    assert main([
        "merge", "--base", str(base_path), "--adapters", str(manifest),
        "--output", str(output), "--tile-rows", "2",
    ]) == 0

    with safe_open(str(output / "model.safetensors"), framework="numpy") as merged:
        assert merged.keys() == ["a.weight", "z.weight"]
        np.testing.assert_allclose(merged.get_tensor("a.weight"), expected["a.weight"])
        np.testing.assert_allclose(merged.get_tensor("z.weight"), expected["z.weight"], rtol=1e-6)

    provenance = json.loads((output / "provenance.json").read_text(encoding="utf-8"))
    assert [item["name"] for item in provenance["adapters"]] == ["first", "second"]
    assert provenance["adapters"][0]["targets"]["z.weight"]["effective_scale"] == 0.75
    assert provenance["base"]["source_digests"]["base.safetensors"]
    assert len(provenance["adapter_sources"]) == 2

    # A published model is never overwritten by a failed second merge.
    original = (output / "provenance.json").read_bytes()
    assert main([
        "merge", "--base", str(base_path), "--adapters", str(manifest),
        "--output", str(output),
    ]) == 2
    assert (output / "provenance.json").read_bytes() == original


def test_rejects_config_only_peft_variant(tmp_path: Path, capsys) -> None:
    base_path = tmp_path / "base.safetensors"
    save_file({"layer.weight": np.ones((2, 2), dtype=np.float32)}, str(base_path))
    adapter_dir = tmp_path / "adapter"
    adapter_dir.mkdir()
    save_file({
        "layer.weight.lora_A.weight": np.eye(2, dtype=np.float32),
        "layer.weight.lora_B.weight": np.eye(2, dtype=np.float32),
    }, str(adapter_dir / "adapter_model.safetensors"))
    (adapter_dir / "adapter_config.json").write_text(
        json.dumps({"peft_type": "LORA", "use_rslora": True}), encoding="utf-8"
    )
    manifest = tmp_path / "adapters.json"
    manifest.write_text(json.dumps({
        "format": "streaming-lora-fusion/v1",
        "adapters": [{"path": "adapter"}],
    }), encoding="utf-8")

    assert main([
        "merge", "--base", str(base_path), "--adapters", str(manifest),
        "--output", str(tmp_path / "merged"),
    ]) == 2
    assert "use_rslora" in capsys.readouterr().err


def test_rejects_quantized_base_tensor(tmp_path: Path, capsys) -> None:
    base_path = tmp_path / "quantized.safetensors"
    save_file({"layer.weight": np.ones((2, 2), dtype=np.int8)}, str(base_path))
    manifest = tmp_path / "adapters.json"
    manifest.write_text(json.dumps({
        "format": "streaming-lora-fusion/v1",
        "adapters": [{"path": "unused.safetensors"}],
    }), encoding="utf-8")

    assert main([
        "merge", "--base", str(base_path), "--adapters", str(manifest),
        "--output", str(tmp_path / "merged"),
    ]) == 2
    assert "unsupported/quantized dtype I8" in capsys.readouterr().err
