from iterator_dataflow import AnalysisLimits, analyze


def test_generator_materialization_and_reuse_are_attributed():
    source = """def values():
    yield 1
stream = values()
items = list(stream)
for value in stream:
    pass
for value in stream:
    pass
"""
    findings = analyze(source, "sample.py")
    assert [(item["code"], item["line"]) for item in findings] == [
        ("eager-materialization", 4), ("repeated-traversal", 7)]
    assert all(item["confidence"] in {"high", "medium", "low"} for item in findings)


def test_partial_consumption_and_limits_are_reported():
    findings = analyze("stream = (x for x in range(4))\nnext(stream)\n", limits=AnalysisLimits())
    assert findings[0]["code"] == "uncertain-consumption"
    limited = analyze("x = (n for n in range(5))\n", limits=AnalysisLimits(max_nodes=2))
    assert any(item["code"] == "analysis-limit" for item in limited)
