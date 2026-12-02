import pytest

from python_wheel_resolver import ResolutionError, resolve
from python_wheel_resolver.resolver import satisfies


def test_platform_and_universal_ranking_and_rejection():
    result = resolve({"environment": {"python": "3.11", "platform": "manylinux_2_17_x86_64"},
                      "requirements": {"demo": ">=1"}, "packages": [{"name": "demo", "versions": [
                          {"version": "2", "wheels": ["demo-2-cp311-cp311-win_amd64.whl"]},
                          {"version": "1.5", "wheels": ["demo-1.5-py3-none-any.whl"]},
                          {"version": "1.9", "wheels": ["demo-1.9-cp311-cp311-manylinux_2_17_x86_64.whl"]}]}]})
    assert result["packages"]["demo"]["version"] == "1.9"
    assert "no wheel tag" in result["rejected"]["demo"][0]["reasons"][0]


def test_conflict_path_and_specifier_validation():
    data = {"environment": {"python": "3.11", "platform": "any"}, "requirements": {"app": ">=1"},
            "packages": [{"name": "app", "versions": [{"version": "1", "wheels": ["app-1-py3-none-any.whl"], "dependencies": {"lib": "<2"}}]},
                         {"name": "lib", "versions": [{"version": "2", "wheels": ["lib-2-py3-none-any.whl"]}]}]}
    with pytest.raises(ResolutionError, match=r"app -> lib"):
        resolve(data)
    assert satisfies("1.4", ">=1,<2")
    with pytest.raises(ResolutionError, match="unsupported"):
        satisfies("1", "^1")
