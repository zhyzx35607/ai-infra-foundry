import json
import resource
import subprocess
import tempfile
import time
from pathlib import Path

root = Path(__file__).resolve().parents[1]
header = json.dumps({f"tensor_{i:06}": {"dtype": "U8", "shape": [0], "data_offsets": [0, 0]} for i in range(50000)}, separators=(",", ":")).encode()
subprocess.run(["cargo", "build", "--quiet", "--offline", "--release", "--manifest-path", str(root / "Cargo.toml")], check=True)
metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path", str(root / "Cargo.toml")], text=True))
binary = Path(metadata["target_directory"]) / "release" / "safetensors-audit"
with tempfile.NamedTemporaryFile() as artifact:
    artifact.write(len(header).to_bytes(8, "little") + header)
    artifact.flush()
    started = time.perf_counter()
    completed = subprocess.run([str(binary), artifact.name], capture_output=True, text=True, check=False)
    elapsed = time.perf_counter() - started
    if completed.returncode != 0:
        raise SystemExit(completed.stderr or completed.stdout)
    report = json.loads(completed.stdout)
    print(json.dumps({"header_bytes": len(header), "tensors": report["tensors"], "elapsed_seconds_including_process_startup": elapsed, "header_mib_per_second": len(header) / (1024 * 1024 * elapsed), "child_peak_rss_kib": resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}, sort_keys=True))
