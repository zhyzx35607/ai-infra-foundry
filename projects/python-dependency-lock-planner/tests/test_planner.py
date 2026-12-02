import json

import pytest

from python_dependency_lock_planner import (
    ResolutionConflict,
    explain_conflict,
    parse_requirement,
    resolve,
)
from python_dependency_lock_planner.model import Version
from python_dependency_lock_planner.requirements import marker_applies, satisfies


def test_requirement_constraints_extras_and_python_markers():
    requirement = parse_requirement('Widget[fast,tests]>=1.2,<2; python_version >= "3.11"')
    assert requirement.name == "widget"
    assert requirement.extras == {"fast", "tests"}
    assert marker_applies(requirement.marker, "3.12")
    assert not marker_applies(requirement.marker, "3.10")
    assert satisfies(Version.parse("1.9"), ">=1.2,<2")
    assert not satisfies(Version.parse("2.0"), ">=1.2,<2")


def test_backtracking_propagates_constraints_and_emits_reproducible_provenance():
    metadata = {
        "packages": [
            {"name": "app", "versions": [{"version": "1", "dependencies": ["lib<2", "plugin>=1"]}]},
            {"name": "lib", "versions": [{"version": "2"}, {"version": "1.5"}]},
            {"name": "plugin", "versions": [{"version": "1", "dependencies": ["lib>=1.4"]}]},
        ]
    }
    first = resolve(metadata, ["app==1"], "3.12")
    second = resolve(metadata, ["app==1"], "3.12")
    assert json.dumps(first, sort_keys=True) == json.dumps(second, sort_keys=True)
    assert first["packages"]["lib"]["version"] == "1.5"
    assert first["packages"]["lib"]["selected_because"] == [
        {"requirement": "<2", "source": "app==1"},
        {"requirement": ">=1.4", "source": "plugin==1"},
    ]
    assert len(first["dependency_edges"]) == 3


def test_marker_omits_inapplicable_dependency_and_conflicts_are_bounded():
    metadata = {
        "packages": [
            {
                "name": "app",
                "versions": [{"version": "1", "dependencies": ["lib<2; python_version < '3.11'"]}],
            },
            {"name": "lib", "versions": [{"version": "3"}]},
        ]
    }
    assert "lib" not in resolve(metadata, ["app"], "3.12")["packages"]
    assert marker_applies("python_version < '3.11'", "3.10")
    conflict = {
        "packages": [
            {"name": "a", "versions": [{"version": "1", "dependencies": ["shared<2"]}]},
            {"name": "b", "versions": [{"version": "1", "dependencies": ["shared>=2"]}]},
            {"name": "shared", "versions": [{"version": "1"}, {"version": "2"}]},
        ]
    }
    with pytest.raises(ResolutionConflict) as error:
        resolve(conflict, ["a", "b"], "3.12", search_limit=2)
    assert error.value.report["status"] == "unsatisfiable"
    assert error.value.report["package"] == "shared"
    assert len(error.value.report["requirements"]) == 2
    assert explain_conflict(conflict, ["a", "b"], "3.12", 2)["minimal_requirement_set"]


def test_extras_activate_extra_marked_dependencies():
    metadata = {
        "packages": {
            "app": [
                {
                    "version": "1",
                    "dependencies": ["feature-lib>=2; extra == 'fast'"],
                }
            ],
            "feature-lib": [{"version": "2"}],
        }
    }
    plan = resolve(metadata, ["app[fast]"], "3.12")
    assert plan["packages"]["feature-lib"]["version"] == "2"
    assert plan["dependency_edges"][0]["to"] == "feature-lib"
    assert "feature-lib" not in resolve(metadata, ["app"], "3.12")["packages"]


def test_search_limit_reports_exhaustion():
    metadata = {
        "packages": [
            {
                "name": "pkg",
                "versions": [{"version": "2", "dependencies": ["missing"]}, {"version": "1"}],
            }
        ]
    }
    with pytest.raises(ResolutionConflict, match="search limit") as error:
        resolve(metadata, ["pkg>=1"], "3.12", search_limit=1)
    assert error.value.report["status"] == "limit_reached"
