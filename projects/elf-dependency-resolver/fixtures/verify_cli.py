#!/usr/bin/env python3
"""Run deterministic CLI checks against generated synthetic ELF trees."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

sys.dont_write_bytecode = True


def invoke(binary, root, elf_name, fmt="json"):
    command = [str(binary), "--format", fmt]
    for directory in (root / "env-a", root / "env-b"):
        command.extend(("--env-path", str(directory)))
    command.extend(("--system-root", str(root / "system"), str(root / "bin" / elf_name)))
    return subprocess.run(command, check=False, capture_output=True, text=True)


def report_for(binary, root, elf_name, expected_status):
    result = invoke(binary, root, elf_name)
    if result.returncode != expected_status or result.stderr:
        raise AssertionError(
            f"{elf_name}: expected exit {expected_status}, got {result.returncode}; "
            f"stderr={result.stderr!r}"
        )
    return json.loads(result.stdout)


def main():
    if len(sys.argv) != 2:
        raise SystemExit(f"usage: {sys.argv[0]} PATH_TO_ELF_DEPENDENCY_RESOLVER")

    binary = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(
        prefix="elf-resolver-", dir=Path(__file__).resolve().parent
    ) as temporary:
        root = Path(temporary) / "tree"
        from generate import generate_tree

        generate_tree(root)

        first = invoke(binary, root, "app")
        second = invoke(binary, root, "app")
        if first.returncode != 1 or second.returncode != 1 or first.stderr or second.stderr:
            raise AssertionError("main fixture did not return its expected finding report")
        if first.stdout != second.stdout:
            raise AssertionError("JSON output changed between identical runs")
        report = json.loads(first.stdout)
        root_edges = {
            edge["needed"]: edge
            for edge in report["edges"]
            if edge["from"] == report["root"]
        }
        assert root_edges["libalpha.so"]["status"] == "resolved"
        assert root_edges["libalpha.so"]["selected_from"]["source"] == "runpath"
        assert root_edges["libsystem.so"]["selected_from"]["source"] == "system"
        assert root_edges["libambiguous.so"]["status"] == "ambiguous"
        assert len(root_edges["libambiguous.so"]["candidates"]) == 2
        assert root_edges["libmissing.so"]["status"] == "missing"
        codes = {diagnostic["code"] for diagnostic in report["diagnostics"]}
        assert {"MISSING_LIBRARY", "AMBIGUOUS_LIBRARY", "DEPENDENCY_CYCLE"} <= codes

        rpath = report_for(binary, root, "rpath-app", 1)
        rpath_edge = rpath["edges"][0]
        assert rpath_edge["needed"] == "libpreferred.so"
        assert rpath_edge["status"] == "ambiguous"
        assert rpath_edge["selected_from"]["source"] == "rpath"

        inherited = report_for(binary, root, "rpath-chain", 0)
        leaf_edge = next(edge for edge in inherited["edges"] if edge["needed"] == "libleaf.so")
        assert leaf_edge["status"] == "resolved"
        assert leaf_edge["selected_from"]["source"] == "rpath"

        runpath = report_for(binary, root, "runpath-chain", 1)
        runpath_edges = {edge["needed"]: edge for edge in runpath["edges"]}
        assert runpath_edges["libmiddle-run.so"]["status"] == "resolved"
        assert runpath_edges["libleaf-run.so"]["status"] == "missing"

        text_first = invoke(binary, root, "app", "text")
        text_second = invoke(binary, root, "app", "text")
        if text_first.returncode != 1 or text_first.stdout != text_second.stdout:
            raise AssertionError("text output changed between identical runs")
        if "searched=" not in text_first.stdout or "selected=runpath@" not in text_first.stdout:
            raise AssertionError("text report omitted edge search provenance")

    print("stable text/JSON and synthetic loader diagnostics verified")


if __name__ == "__main__":
    main()
