"""Command-line interface."""

import argparse
import json
import sys
from pathlib import Path

from .analyzer import analyze
from .protobuf import ProtobufError, parse_model


def main(argv=None):
    parser = argparse.ArgumentParser(description="Analyze ONNX tensor shapes without inference")
    parser.add_argument("model", type=Path)
    args = parser.parse_args(argv)
    try:
        with args.model.open("rb") as stream:
            data = stream.read(16 * 1024 * 1024 + 1)
        report = analyze(parse_model(data))
    except (OSError, ProtobufError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(report, sort_keys=True, indent=2))
    return 1 if any(d["kind"] == "invalid_shape" for d in report["diagnostics"]) else 0


if __name__ == "__main__":
    raise SystemExit(main())
