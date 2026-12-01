#!/usr/bin/env python3
import json
import sys

for line in sys.stdin:
    record = json.loads(line)
    tokens = []
    for part in record["text"].split():
        start = record["text"].index(part, tokens[-1]["end"] if tokens else 0)
        tokens.append({"id": sum(part.encode("utf-8")), "start": start, "end": start + len(part), "special": part == "<eos>"})
    print(json.dumps({"version": 1, "tokens": tokens}, separators=(",", ":")), flush=True)
