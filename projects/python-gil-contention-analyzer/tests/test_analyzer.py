import io
import json

from python_gil_contention_analyzer.analyzer import analyze
from python_gil_contention_analyzer.cli import main
from python_gil_contention_analyzer.parser import Event, parse_jsonl


def test_competing_threads_get_wait_hold_and_region_attribution():
    events = [
        Event(0, 1, "thread_start"),
        Event(1, 1, "acquire", "worker.compute"),
        Event(2, 2, "thread_start"),
        Event(3, 2, "acquire", "worker.hash"),
        Event(8, 1, "release"),
        Event(11, 2, "release"),
    ]
    report = analyze(events)
    first = report["threads"]["1"]
    second = report["threads"]["2"]
    assert (first["hold_ns"], first["overlap_ns"]) == (7, 6)
    assert (second["wait_ns"], second["hold_ns"]) == (5, 3)
    assert first["regions"]["worker.compute"]["hold_ns"] == 7
    assert second["regions"]["worker.hash"]["wait_ns"] == 5


def test_blocking_is_not_counted_as_gil_wait_and_truncated_hold_is_closed():
    report = analyze([
        Event(0, 7, "thread_start"),
        Event(1, 7, "acquire"),
        Event(4, 7, "blocked"),
        Event(9, 7, "thread_end"),
    ])
    thread = report["threads"]["7"]
    assert thread["hold_ns"] == 3
    assert thread["blocked_ns"] == 5
    assert thread["wait_ns"] == 0


def test_stream_parser_bounds_malformed_records_and_reports_bad_timestamps():
    lines = [
        '{"schema_version":1,"timestamp_ns":5,"thread_id":1,"event":"acquire"}',
        '{"schema_version":1,"timestamp_ns":-1,"thread_id":1,"event":"release"}',
        "{broken",
    ]
    parsed = parse_jsonl(io.BytesIO(("\n".join(lines) + "\n").encode()), max_diagnostics=2)
    assert len(parsed.events) == 1
    assert [item["code"] for item in parsed.diagnostics] == ["malformed_record", "malformed_record"]
    oversized = parse_jsonl(io.BytesIO(b"x" * 100_000), max_bytes=200, max_record_bytes=32)
    assert oversized.bytes_read <= 200
    assert len(oversized.diagnostics) <= 100


def test_cli_writes_per_thread_timeline_jsonl(tmp_path, monkeypatch, capsys):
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
    assert rows[0]["thread_id"] == 3
    assert rows[0]["state"] == "gil_hold"
