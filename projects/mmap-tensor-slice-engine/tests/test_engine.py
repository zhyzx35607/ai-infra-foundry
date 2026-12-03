from __future__ import annotations

import json
import struct
import tempfile
import unittest
from pathlib import Path

from tensor_slice import (
    MappedSafetensors,
    iter_cast_chunks,
    iter_slice_chunks,
    plan_slice,
    reduce_slice,
    write_safetensors_atomic,
    write_safetensors_stream_atomic,
)


class SliceEngineTests(unittest.TestCase):
    def test_rectangular_slice_reductions_cast_and_atomic_round_trip(self) -> None:
        with tempfile.TemporaryDirectory() as temporary_dir:
            root = Path(temporary_dir)
            source_path = root / "input.safetensors"
            output_path = root / "slice.safetensors"
            values = tuple(range(12))
            payload = struct.pack("<12h", *values)
            write_safetensors_atomic(source_path, {"matrix": ("I16", (3, 4), payload)})

            with MappedSafetensors(source_path) as source:
                info = source.tensors["matrix"]
                plan = plan_slice(info, ((1, 3), (1, 4)))
                self.assertEqual(plan.selected_bytes, 12)
                self.assertEqual(len(plan.spans), 2)

                chunks = iter_slice_chunks(source, plan, 4)
                raw_chunks = list(chunks)
                self.assertEqual(b"".join(raw_chunks), struct.pack("<6h", 5, 6, 7, 9, 10, 11))
                self.assertEqual(chunks.stats.bytes_visited, 12)
                self.assertLessEqual(chunks.stats.max_chunk_bytes, 4)

                self.assertEqual(reduce_slice(source, plan, "sum", 4).value, 48)
                self.assertEqual(reduce_slice(source, plan, "min", 4).value, 5)
                self.assertEqual(reduce_slice(source, plan, "max", 4).value, 11)
                self.assertEqual(reduce_slice(source, plan, "mean", 4).value, 8.0)

                cast_chunks = list(iter_cast_chunks(source, plan, "F32", 8))
                cast_values = [
                    value
                    for chunk in cast_chunks
                    for value in struct.unpack("<" + "f" * (len(chunk) // 4), chunk)
                ]
                self.assertEqual(cast_values, [5.0, 6.0, 7.0, 9.0, 10.0, 11.0])
                self.assertTrue(all(len(chunk) <= 8 for chunk in cast_chunks))

                output_chunks = iter_slice_chunks(source, plan, 4)
                write_safetensors_stream_atomic(
                    output_path,
                    {"matrix": ("I16", (2, 3), output_chunks)},
                )
                self.assertEqual(output_chunks.stats.bytes_visited, 12)

            with MappedSafetensors(output_path) as extracted:
                extracted_info = extracted.tensors["matrix"]
                self.assertEqual(extracted_info.shape, (2, 3))
                self.assertEqual(
                    extracted.read_span(extracted_info, 0, extracted_info.nbytes),
                    struct.pack("<6h", 5, 6, 7, 9, 10, 11),
                )

    def test_header_limit_and_shape_byte_validation(self) -> None:
        with tempfile.TemporaryDirectory() as temporary_dir:
            path = Path(temporary_dir) / "valid.safetensors"
            write_safetensors_atomic(path, {"value": ("F32", (1,), struct.pack("<f", 2.0))})
            with self.assertRaisesRegex(ValueError, "exceeds configured limit"):
                MappedSafetensors(path, max_header_bytes=4)

            malformed = Path(temporary_dir) / "malformed.safetensors"
            header = json.dumps(
                {"value": {"dtype": "F32", "shape": [2], "data_offsets": [0, 4]}},
                separators=(",", ":"),
            ).encode("utf-8")
            malformed.write_bytes(len(header).to_bytes(8, "little") + header + struct.pack("<f", 2.0))
            with self.assertRaisesRegex(ValueError, "does not match shape and dtype"):
                MappedSafetensors(malformed)

    def test_header_rejects_duplicate_keys_unsupported_dtype_and_payload_gaps(self) -> None:
        with tempfile.TemporaryDirectory() as temporary_dir:
            root = Path(temporary_dir)
            malformed_headers = (
                (
                    "duplicate.safetensors",
                    b'{"value":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},'
                    b'"value":{"dtype":"U8","shape":[1],"data_offsets":[0,1]}}',
                    b"\x01",
                    "duplicate JSON object key",
                ),
                (
                    "dtype.safetensors",
                    b'{"value":{"dtype":"F8","shape":[1],"data_offsets":[0,1]}}',
                    b"\x00",
                    "unsupported dtype",
                ),
                (
                    "gap.safetensors",
                    b'{"value":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}',
                    b"\x00\x01",
                    "gap before tensor",
                ),
            )
            for filename, header, payload, error in malformed_headers:
                with self.subTest(filename=filename):
                    path = root / filename
                    path.write_bytes(len(header).to_bytes(8, "little") + header + payload)
                    with self.assertRaisesRegex(ValueError, error):
                        MappedSafetensors(path)

    def test_failed_stream_write_preserves_existing_destination(self) -> None:
        with tempfile.TemporaryDirectory() as temporary_dir:
            destination = Path(temporary_dir) / "existing.safetensors"
            destination.write_bytes(b"previous contents")
            with self.assertRaisesRegex(ValueError, "expected 4"):
                write_safetensors_stream_atomic(
                    destination,
                    {"value": ("I32", (1,), (b"\x01\x00",))},
                )
            self.assertEqual(destination.read_bytes(), b"previous contents")
            self.assertEqual(list(destination.parent.iterdir()), [destination])

    def test_empty_selection_has_sum_identity(self) -> None:
        with tempfile.TemporaryDirectory() as temporary_dir:
            path = Path(temporary_dir) / "empty.safetensors"
            write_safetensors_atomic(path, {"value": ("I16", (2, 2), struct.pack("<4h", 1, 2, 3, 4))})
            with MappedSafetensors(path) as source:
                plan = plan_slice(source.tensors["value"], ((1, 1), (0, 2)))
                self.assertEqual(plan.selected_bytes, 0)
                chunks = iter_slice_chunks(source, plan, 2)
                self.assertEqual(list(chunks), [])
                self.assertEqual(chunks.stats.max_chunk_bytes, 0)
                self.assertEqual(reduce_slice(source, plan, "sum", 2).value, 0)
                with self.assertRaisesRegex(ValueError, "undefined for an empty selection"):
                    reduce_slice(source, plan, "mean", 2)


if __name__ == "__main__":
    unittest.main()
