import pytest

from bounded_jsonpath.engine import (
    BudgetError,
    Limits,
    QueryError,
    compile_query,
    evaluate,
    explain,
)


def test_paths_slices_wildcards_and_filter_order():
    document = {"items": [{"name": "a", "score": 3}, {"name": "b", "score": 8}, {"name": "c", "score": 5}]}
    assert evaluate("$.items[1].name", document) == ["b"]
    assert evaluate("$.items[0:3:2].name", document) == ["a", "c"]
    assert evaluate("$.items[?(@.score >= 5)].name", document) == ["b", "c"]
    assert evaluate("$.items[*].score", document) == [3, 8, 5]
    assert explain("$.items[*]")["operations"][-1] == {"op": "wildcard"}


def test_syntax_and_resource_limits_are_explicit():
    with pytest.raises(QueryError, match="offset"):
        compile_query("$..secret")
    with pytest.raises(QueryError, match="zero"):
        compile_query("$[::0]")
    with pytest.raises(BudgetError, match="result"):
        evaluate("$[*]", [1, 2, 3], Limits(max_results=2))
    with pytest.raises(BudgetError, match="filter step"):
        evaluate("$[?(@.x > 0)]", [{"x": 1}] * 3, Limits(max_filter_steps=2))
    with pytest.raises(BudgetError, match="depth"):
        evaluate("$.a.b", {"a": {"b": 1}}, Limits(max_depth=1))
