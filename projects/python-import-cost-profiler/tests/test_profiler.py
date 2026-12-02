import json

import pytest

from import_cost_profiler.profiler import ProfileError, capture, diff, load_profile


def test_capture_fixture_records_tree_and_metadata():
    result = capture("import synthetic_app.entry; import synthetic_app.entry", cwd="tests/fixtures")
    rows = {row["module"]: row for row in result["modules"]}
    assert "synthetic_app.entry" in rows
    assert "synthetic_app.leaf" in rows
    # CPython reports leaf as a sibling while entry's inclusive duration covers its load.
    assert rows["synthetic_app.entry"]["inclusive_us"] >= rows["synthetic_app.entry"]["self_us"]
    assert rows["synthetic_app.entry"]["inclusive_us"] >= rows["synthetic_app.entry"]["self_us"]
    assert result["metadata"]["python"] and result["metadata"]["platform"]
    assert result["cached_imports"] == {
        "available": False,
        "count": None,
        "time_us": None,
        "reason": "CPython importtime excludes sys.modules cache hits",
    }


def test_diff_is_stable_and_thresholded():
    before = {"modules": [{"module": "pkg.old", "self_us": 100, "inclusive_us": 150},
                          {"module": "pkg.slow", "self_us": 100, "inclusive_us": 100}]}
    after = {"modules": [{"module": "pkg.new", "self_us": 50, "inclusive_us": 60},
                         {"module": "pkg.slow", "self_us": 200, "inclusive_us": 210}]}
    result = diff(before, after, min_added_us=40, regression_us=50, regression_percent=50)
    assert [(r["module"], r["classification"]) for r in result["changes"]] == [
        ("pkg.slow", "regressed"), ("pkg.new", "added"), ("pkg.old", "removed")]


def test_timeout_and_malformed_profile(tmp_path):
    with pytest.raises(ProfileError, match="timeout"):
        capture("import time; time.sleep(2)", timeout=0.05)
    path = tmp_path / "broken.json"
    path.write_text(json.dumps({"schema": "python-import-cost-profile/v1", "metadata": {}, "modules": [{"module": "x"}]}))
    with pytest.raises(ProfileError, match="malformed"):
        load_profile(path)
