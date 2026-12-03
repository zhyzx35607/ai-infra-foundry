from pathlib import Path

from protocol_bounds.analyzer import analyze_source

PROJECT_ROOT = Path(__file__).parents[1]
FIXTURES = PROJECT_ROOT / "fixtures"


def analyze_fixture(name):
    path = FIXTURES / name
    return analyze_source(path.read_text(encoding="utf-8"), filename=str(path))


def test_checked_length_bounds_allocation_with_stable_location():
    first = analyze_fixture("checked_length.py")
    second = analyze_fixture("checked_length.py")

    assert first == second
    [finding] = first["findings"]
    assert finding["function"] == "parse_checked"
    assert finding["sink"] == "allocation"
    assert finding["status"] == "bounded"
    assert 0 <= finding["bound"] <= 4096
    assert finding["confidence"] in {"high", "medium"}
    assert finding["line"] == 5
    assert finding["column"] > 0


def test_unchecked_allocation_and_read_remain_unknown():
    result = analyze_fixture("unchecked_allocation.py")
    findings = result["findings"]

    assert {finding["sink"] for finding in findings} == {"allocation", "read"}
    assert all(finding["function"] == "parse_unchecked" for finding in findings)
    assert all(finding["status"] == "unknown" for finding in findings)
    assert all(finding["bound"] is None for finding in findings)
    assert all(finding["confidence"] == "unknown" for finding in findings)
    assert all(finding["reason"] for finding in findings)
    assert {finding["unknown_state"] for finding in findings} == {
        "integer_conversion_width_unknown",
        "unbounded_arithmetic",
    }
    assert {finding["line"] for finding in findings} == {3, 4}


def test_indirect_alias_and_arithmetic_bound_flow_to_slice():
    result = analyze_fixture("indirect_slice.py")

    [finding] = result["findings"]
    assert finding["function"] == "parse_indirect"
    assert finding["sink"] == "slice"
    assert finding["status"] == "bounded"
    assert 0 <= finding["bound"] <= 1024
    assert finding["confidence"] in {"high", "medium"}
    assert finding["line"] == 8
    assert finding["column"] > 0


def test_struct_unpack_preserves_tuple_field_bounds():
    source = (
        'from struct import unpack\n\n'
        'def parse_struct(src: bytes):\n'
        '    label, length = unpack(">2sH", src[:4])\n'
        '    return bytearray(length)\n'
    )

    [finding] = analyze_source(source, filename="struct_parser.py")["findings"]
    assert finding["function"] == "parse_struct"
    assert finding["sink"] == "allocation"
    assert finding["status"] == "bounded"
    assert finding["bound"] == 65535
    assert finding["line"] == 5


def test_minimum_and_maximum_clamps_propagate_bounds():
    source = (
        'def parse_clamped(data: bytes):\n'
        '    raw = int.from_bytes(data, "big")\n'
        '    length = max(0, min(raw, 512))\n'
        '    return bytearray(length)\n'
    )

    [finding] = analyze_source(source, filename="clamped_parser.py")["findings"]
    assert finding["sink"] == "allocation"
    assert finding["status"] == "bounded"
    assert finding["bound"] == 512
