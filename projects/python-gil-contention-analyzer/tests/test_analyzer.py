import io
import json

from python_gil_contention_analyzer.analyzer import analyze
from python_gil_contention_analyzer.cli import main
from python_gil_contention_analyzer.parser import parse_jsonl


def _trace(*events):
    return io.BytesIO("".join(json.dumps(event) + "\n" for event in events).encode())


def test_contended_acquisition_is_handed_off_and_attributed_to_both_threads():
    parsed = parse_jsonl(
        _trace(
            {"schema_version": 1, "timestamp_ns": 0, "thread_id": 1, "event": "thread_start"},
            {
                "schema_version": 1,
                "timestamp_ns": 1,
                "thread_id": 1,
                "event": "acquire",
                "code_region": "compute",
            },
            {"schema_version": 1, "timestamp_ns": 2, "thread_id": 2, "event": "thread_start"},
            {
                "schema_version": 1,
                "timestamp_ns": 3,
                "thread_id": 2,
                "event": "acquire",
                "code_region": "hash",
            },
            {"schema_version": 1, "timestamp_ns": 8, "thread_id": 1, "event": "release"},
            {"schema_version": 1, "timestamp_ns": 11, "thread_id": 2, "event": "release"},
            {"schema_version": 1, "timestamp_ns": 12, "thread_id": 1, "event": "thread_end"},
            {"schema_version": 1, "timestamp_ns": 12, "thread_id": 2, "event": "thread_end"},
        )
    )
    report = analyze(parsed.events)

    first = report["threads"]["1"]
    second = report["threads"]["2"]
    assert (first["hold_ns"], first["overlap_ns"], first["handoffs"]) == (7, 5, 1)
    assert (second["wait_ns"], second["hold_ns"], second["overlap_ns"]) == (5, 3, 5)
    assert first["regions"]["compute"]["hold_ns"] == 7
    assert second["regions"]["hash"]["wait_ns"] == 5
    assert report["process"]["gil_acquisition_count"] == 2
    assert report["process"]["gil_acquisitions_per_second"] == 166_666_666.666667
    assert not report["diagnostics"]


def test_replay_attributes_competition_blocking_and_incomplete_intervals():
    parsed = parse_jsonl(
        _trace(
            {"schema_version": 1, "timestamp_ns": 0, "thread_id": 1, "event": "thread_start"},
            {"schema_version": 1, "timestamp_ns": 1, "thread_id": 1, "event": "acquire", "code_region": "cpu"},
            {"schema_version": 1, "timestamp_ns": 2, "thread_id": 2, "event": "thread_start"},
            {"schema_version": 1, "timestamp_ns": 3, "thread_id": 2, "event": "acquire", "code_region": "hash"},
            {"schema_version": 1, "timestamp_ns": 4, "thread_id": 3, "event": "thread_start"},
            {"schema_version": 1, "timestamp_ns": 4, "thread_id": 3, "event": "run"},
            {"schema_version": 1, "timestamp_ns": 5, "thread_id": 3, "event": "blocked"},
            {"schema_version": 1, "timestamp_ns": 8, "thread_id": 3, "event": "scheduled"},
        )
    )
    report = analyze(parsed.events)

    assert not parsed.diagnostics
    assert report["process"]["ownership_ns"] == 7
    assert report["process"]["waiting_ns"] == 5
    assert report["process"]["blocking_ns"] == 3
    assert report["threads"]["1"]["hold_ns"] == 7
    assert report["threads"]["2"]["wait_ns"] == 5
    assert report["threads"]["2"]["hold_ns"] == 0
    assert report["threads"]["2"]["regions"]["hash"]["wait_ns"] == 5
    assert report["threads"]["3"]["wait_ns"] == 0
    assert report["threads"]["3"]["blocked_ns"] == 3
    assert [
        (interval["state"], interval["start_ns"], interval["end_ns"])
        for interval in report["timelines"]["3"]
        if interval["state"] in {"run", "blocked"}
    ] == [("run", 4, 5), ("blocked", 5, 8), ("run", 8, 8)]
    assert {item["code"] for item in report["diagnostics"]} >= {
        "incomplete_hold",
        "incomplete_wait",
    }
    assert report == analyze(parsed.events)


def test_timestamp_validation_and_malformed_input_limits():
    rows = [
        {"schema_version": 1, "timestamp_ns": 5, "thread_id": 1, "event": "acquire"},
        {"schema_version": 1, "timestamp_ns": -1, "thread_id": 1, "event": "release"},
        {"schema_version": 1, "timestamp_ns": 4, "thread_id": 1, "event": "release"},
    ]
    stream = io.BytesIO(("\n".join(json.dumps(row) for row in rows) + "\n{broken\n").encode())
    parsed = parse_jsonl(stream, max_diagnostics=2)
    assert len(parsed.events) == 2
    assert [item["code"] for item in parsed.diagnostics] == ["malformed_record", "clock_regression"]
    assert parsed.diagnostics_dropped == 1

    oversized = parse_jsonl(io.BytesIO(b"x" * 100_000), max_bytes=200, max_record_bytes=32)
    assert oversized.bytes_read <= 200
    assert len(oversized.diagnostics) <= 100
    assert oversized.truncated

    deeply_nested = b"[" * 2_000 + b"]" * 2_000
    rejected = parse_jsonl(io.BytesIO(deeply_nested), max_record_bytes=4_096)
    assert not rejected.events
    assert rejected.diagnostics[0]["code"] == "malformed_record"

    event_limited = parse_jsonl(
        _trace(
            {"schema_version": 1, "timestamp_ns": 1, "thread_id": 1, "event": "run"},
            {"schema_version": 1, "timestamp_ns": 2, "thread_id": 1, "event": "runnable"},
        ),
        max_events=1,
    )
    assert len(event_limited.events) == 1
    assert event_limited.truncated
    assert event_limited.diagnostics[0]["code"] == "event_limit"


def test_cli_writes_per_thread_timeline_jsonl(tmp_path, capsys):
    trace = tmp_path / "trace.jsonl"
    trace.write_text(
        '{"schema_version":1,"timestamp_ns":0,"thread_id":3,"event":"acquire","code_region":"main"}\n'
        '{"schema_version":1,"timestamp_ns":4,"thread_id":3,"event":"release"}\n'
    )
    target = tmp_path / "timeline.jsonl"
    assert main([str(trace), "--timeline", str(target)]) == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["threads"]["3"]["hold_ns"] == 4
    rows = [json.loads(row) for row in target.read_text().splitlines()]
    assert any(row["thread_id"] == 3 and row["state"] == "gil_hold" for row in rows)
