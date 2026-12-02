import json

import pytest

from vector_pq.core import Codebook, encode, evaluate, load_vectors, train


def test_determinism_encoding_and_hand_computable_error(tmp_path):
    path = tmp_path / "vectors.jsonl"
    path.write_text("[0,0]\n[0,2]\n[10,0]\n[10,2]\n", encoding="utf-8")
    rows = load_vectors(path, subspaces=2)
    first = train(rows, subspaces=2, clusters=1, seed=7)
    second = train(rows, subspaces=2, clusters=1, seed=7)
    assert first.to_json().encode() == second.to_json().encode()
    assert encode(rows, first) == [[0, 0]] * 4
    metrics = evaluate(rows, Codebook.from_json(first.to_json()))
    assert metrics.mean_squared_error == pytest.approx(13.0)
    assert metrics.mean_squared_error_per_subspace == pytest.approx([25.0, 1.0])


def test_parser_bounds_and_shape_validation(tmp_path):
    path = tmp_path / "bad.jsonl"
    path.write_text(json.dumps([1, float("nan")]) + "\n", encoding="utf-8")
    with pytest.raises(ValueError, match="non-finite"):
        load_vectors(path)
    path.write_text("[1,2,3]\n", encoding="utf-8")
    with pytest.raises(ValueError, match="dimension"):
        load_vectors(path, subspaces=2)
