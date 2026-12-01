import io
import json

import pytest

from asyncio_leak_auditor.analyzer import AnalysisError, analyze_jsonl
from asyncio_leak_auditor.synthetic import trace


def test_scenarios_report_expected_lifecycles():
    clean = analyze_jsonl(_stream("clean"))
    assert clean["diagnostics"] == []
    assert analyze_jsonl(_stream("leak"))["summary"]["orphaned_task"] == 2
    cancellation = analyze_jsonl(_stream("cancellation"))
    assert cancellation["summary"]["cancellation_resistant"] == 1
    exception = analyze_jsonl(_stream("exception"))
    assert exception["summary"]["unobserved_exception"] == 1
    diagnostic = next(item for item in cancellation["diagnostics"]
                      if item["kind"] == "cancellation_resistant")
    assert diagnostic["ancestry"] == ["service"]
    assert diagnostic["last_await_site"] is None
    assert diagnostic["cancel_site"] == "shutdown.py:21"
    assert diagnostic["shutdown_phase"] == "cancelling_tasks"


def test_observed_exception_and_terminal_state_are_clean():
    events = [
        {"version": 1, "type": "create", "task": "t"},
        {"version": 1, "type": "exception", "task": "t", "message": "failed"},
        {"version": 1, "type": "observe", "task": "t"},
    ]
    assert analyze_jsonl(io.StringIO("\n".join(map(json.dumps, events)) + "\n"))["diagnostics"] == []


def test_limits_and_ordering_are_enforced():
    with pytest.raises(AnalysisError, match="max_events"):
        analyze_jsonl(_stream("clean"), max_events=1)
    with pytest.raises(AnalysisError, match="max_line_bytes"):
        analyze_jsonl(io.StringIO('{"version":1,"type":"create","task":"' + "x" * 40 + '"}\n'),
                      max_line_bytes=20)
    with pytest.raises(AnalysisError, match="created more than once"):
        analyze_jsonl(io.StringIO('{"version":1,"type":"create","task":"t"}\n'
                                  '{"version":1,"type":"create","task":"t"}\n'))


def _stream(scenario):
    return io.StringIO("".join(json.dumps(event) + "\n" for event in trace(scenario)))
