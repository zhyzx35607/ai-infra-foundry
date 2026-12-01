import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from auditor import audit


class AuditorTest(unittest.TestCase):
    def test_integrity_sets_symlinks_traversal_and_repeatability(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            store = base / "store"
            store.mkdir()
            content = b"known object"
            digest = hashlib.sha256(content).hexdigest()
            first = store / digest[:2] / digest[2:]
            first.parent.mkdir()
            first.write_bytes(content)
            duplicate = store / "ff" / digest[2:]
            duplicate.parent.mkdir()
            duplicate.write_bytes(content)
            corrupt_bytes = b"wrong bytes"
            corrupt_digest = hashlib.sha256(corrupt_bytes).hexdigest()
            corrupt_path = store / corrupt_digest[:2] / corrupt_digest[2:]
            corrupt_path.parent.mkdir()
            corrupt_path.write_bytes(b"modified")
            (store / "escape").symlink_to(base, target_is_directory=True)

            missing = "0" * 64
            manifest = base / "manifest.jsonl"
            manifest.write_text("\n".join(json.dumps({"digest": value}) for value in (digest, missing, "../../etc/passwd")) + "\n")
            before = sorted((path.relative_to(base).as_posix(), path.is_symlink(), path.read_bytes() if path.is_file() and not path.is_symlink() else None)
                            for path in base.rglob("*") if path.is_file() or path.is_symlink())

            first_report = audit(store, manifest)
            second_report = audit(store, manifest)
            after = sorted((path.relative_to(base).as_posix(), path.is_symlink(), path.read_bytes() if path.is_file() and not path.is_symlink() else None)
                           for path in base.rglob("*") if path.is_file() or path.is_symlink())

            self.assertEqual(first_report, second_report)
            self.assertEqual(before, after)
            self.assertEqual(first_report["missing"], [missing])
            self.assertEqual(first_report["duplicates"], [{"digest": digest, "paths": [f"{digest[:2]}/{digest[2:]}", f"ff/{digest[2:]}"]}])
            self.assertEqual(len(first_report["corrupt"]), 2)
            self.assertIn("escape", first_report["malformed_paths"])
            self.assertIn("manifest:line:3", first_report["malformed_paths"])


if __name__ == "__main__":
    unittest.main()
