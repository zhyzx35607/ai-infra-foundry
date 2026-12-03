"""Behavioral checks for CFG edges and stack propagation."""

from __future__ import annotations

import dis
import json
import py_compile
from dataclasses import replace
from pathlib import Path
from types import CodeType

from bytecode_cfg.analyzer import analyze_code, analyze_decoded
from bytecode_cfg.cli import analyze_path, main
from bytecode_cfg.decoder import decode_code

FIXTURE = Path(__file__).parent / "fixtures" / "control_flow.py"


def _module_code() -> CodeType:
    source = FIXTURE.read_text(encoding="utf-8")
    return compile(source, str(FIXTURE), "exec", dont_inherit=True)


def _function_code(module: CodeType, name: str) -> CodeType:
    return next(
        constant
        for constant in module.co_consts
        if isinstance(constant, CodeType) and constant.co_name == name
    )


def test_loop_and_branches_have_stable_cfg_and_stack_ranges() -> None:
    code = _function_code(_module_code(), "loop_and_branch")

    report = analyze_code(code)

    assert report == analyze_code(code)
    assert report["analyzed"] is True
    assert report["blocks"]
    assert {edge["kind"] for edge in report["edges"]} >= {"jump", "fallthrough"}
    block_by_id = {block["id"]: block for block in report["blocks"]}
    assert any(
        block_by_id[edge["target"]]["start_offset"] < block_by_id[edge["source"]]["start_offset"]
        for edge in report["edges"]
        if edge["kind"] == "jump"
    )
    for block in report["blocks"]:
        for field in ("stack_depth_in", "stack_depth_out", "stack_effect"):
            depth_range = block[field]
            assert depth_range["min"] is not None
            assert depth_range["max"] is not None
            assert depth_range["min"] <= depth_range["max"]


def test_exception_handler_has_explicit_exception_edge_depth() -> None:
    code = _function_code(_module_code(), "exception_handler")

    report = analyze_code(code)

    exception_edges = [edge for edge in report["edges"] if edge["kind"] == "exception"]
    assert exception_edges
    assert all(
        edge["stack_depth"]["min"] == edge["stack_depth"]["max"]
        for edge in exception_edges
    )
    assert all(edge["stack_depth"]["min"] is not None for edge in exception_edges)


def test_malformed_join_reports_inconsistent_stack_depth() -> None:
    source = (
        "def choose(flag):\n"
        "    if flag:\n"
        "        value = object()\n"
        "    else:\n"
        "        value = list()\n"
        "    extra = len(())\n"
        "    return value\n"
    )
    code = compile(source, "<malformed-join>", "exec", dont_inherit=True).co_consts[0]
    assert isinstance(code, CodeType)
    instructions = tuple(dis.get_instructions(code))
    first_store = next(item for item in instructions if item.opname == "STORE_FAST")
    malformed_bytes = bytearray(code.co_code)
    malformed_bytes[first_store.offset] = dis.opmap["NOP"]
    malformed_bytes[first_store.offset + 1] = 0
    malformed = code.replace(co_code=bytes(malformed_bytes))

    report = analyze_code(malformed)

    assert any(item["kind"] == "stack-depth-join" for item in report["diagnostics"])
    assert len(report["blocks"]) < 32
    assert len(report["diagnostics"]) < 32


def test_stack_underflow_is_reported_for_malformed_instruction_stream() -> None:
    code = compile("def broken():\n    value = 1\n    return value\n", "<underflow>", "exec").co_consts[0]
    assert isinstance(code, CodeType)
    load_constant = next(
        instruction for instruction in dis.get_instructions(code) if instruction.opname == "LOAD_CONST"
    )
    malformed_bytes = bytearray(code.co_code)
    malformed_bytes[load_constant.offset] = dis.opmap["POP_TOP"]
    malformed_bytes[load_constant.offset + 1] = 0
    malformed = code.replace(co_code=bytes(malformed_bytes))

    report = analyze_code(malformed)

    assert any(item["kind"] == "stack-underflow" for item in report["diagnostics"])


def test_unsupported_opcode_is_reported_without_unbounded_propagation() -> None:
    code = _function_code(_module_code(), "loop_and_branch")
    decoded = decode_code(code)
    unsupported_first = replace(decoded.instructions[0], opname="<250>")
    malformed = replace(decoded, instructions=(unsupported_first, *decoded.instructions[1:]))

    report = analyze_decoded(code, malformed)

    assert report["analyzed"] is False
    assert report["unsupported_opcodes"] == ["<250>"]
    assert any(item["kind"] == "unsupported-opcode" for item in report["diagnostics"])
    assert len(report["blocks"]) < 32
    assert len(report["diagnostics"]) < 32


def test_cli_handles_source_and_pyc_with_deterministic_nested_json(tmp_path: Path, capsys) -> None:
    report = analyze_path(FIXTURE)
    serialized = json.dumps(report, sort_keys=True)

    assert serialized == json.dumps(analyze_path(FIXTURE), sort_keys=True)
    assert main([str(FIXTURE)]) == 0
    assert json.loads(capsys.readouterr().out) == report
    code_names = [item["name"] for item in report["codes"]]
    assert code_names == ["<module>", "loop_and_branch", "exception_handler", "outer", "nested"]
    assert report["codes"][-1]["analysis"]["code"]["qualname"] == "outer.<locals>.nested"

    pyc_path = tmp_path / "control_flow.pyc"
    py_compile.compile(str(FIXTURE), cfile=str(pyc_path), doraise=True)
    pyc_report = analyze_path(pyc_path)
    assert [item["name"] for item in pyc_report["codes"]] == code_names
