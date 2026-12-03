import gzip
import hashlib
import io
import json
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import oci_rootfs.layout as layout_module
from oci_rootfs.layout import LayoutError, materialize


OCI_MANIFEST = "application/vnd.oci.image.manifest.v1+json"
OCI_CONFIG = "application/vnd.oci.image.config.v1+json"
OCI_LAYER = "application/vnd.oci.image.layer.v1.tar"
TEST_DIRECTORY = Path(__file__).resolve().parent


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def make_layer(entries):
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w", format=tarfile.PAX_FORMAT) as archive:
        for name, kind, value in entries:
            member = tarfile.TarInfo(name)
            member.mtime = 0
            if kind == "file":
                payload = value.encode("utf-8") if isinstance(value, str) else value
                member.size = len(payload)
                member.mode = 0o644
                archive.addfile(member, io.BytesIO(payload))
            elif kind == "directory":
                member.type = tarfile.DIRTYPE
                member.mode = 0o755
                archive.addfile(member)
            elif kind == "symlink":
                member.type = tarfile.SYMTYPE
                member.linkname = value
                archive.addfile(member)
            elif kind == "hardlink":
                member.type = tarfile.LNKTYPE
                member.linkname = value
                archive.addfile(member)
            elif kind == "device":
                member.type = tarfile.CHRTYPE
                member.devmajor = 1
                member.devminor = 3
                archive.addfile(member)
            elif kind == "locked-directory":
                member.type = tarfile.DIRTYPE
                member.mode = 0
                archive.addfile(member)
            elif kind == "pax":
                member.pax_headers["SCHILY.xattr.security.capability"] = "unsupported"
                archive.addfile(member)
            else:
                raise AssertionError("unsupported test entry kind")
    return stream.getvalue()


def write_blob(layout, payload):
    blob_digest = digest(payload)
    algorithm, encoded = blob_digest.split(":", 1)
    blob_path = layout / "blobs" / algorithm / encoded
    blob_path.parent.mkdir(parents=True, exist_ok=True)
    blob_path.write_bytes(payload)
    return {"mediaType": "", "digest": blob_digest, "size": len(payload)}, blob_path


def make_layout(
    layout,
    layers,
    *,
    layer_media_type=OCI_LAYER,
    config_updates=None,
    layer_size_delta=0,
    corrupt_layer=False,
    gzip_layers=False,
):
    layout.mkdir(parents=True, exist_ok=True)
    (layout / "oci-layout").write_text('{"imageLayoutVersion":"1.0.0"}', encoding="utf-8")
    descriptors = []
    diff_ids = []
    first_layer_path = None
    for index, layer in enumerate(layers):
        blob = gzip.compress(layer, mtime=0) if gzip_layers else layer
        descriptor, blob_path = write_blob(layout, blob)
        descriptor["mediaType"] = layer_media_type
        if index == 0:
            first_layer_path = blob_path
        descriptors.append(descriptor)
        diff_ids.append(digest(layer))

    if descriptors and layer_size_delta:
        descriptors[0]["size"] += layer_size_delta

    config = {
        "architecture": "amd64",
        "os": "linux",
        "rootfs": {"type": "layers", "diff_ids": diff_ids},
    }
    if config_updates:
        config.update(config_updates)
    config_bytes = json.dumps(config, sort_keys=True, separators=(",", ":")).encode()
    config_descriptor, _ = write_blob(layout, config_bytes)
    config_descriptor["mediaType"] = OCI_CONFIG
    manifest = {
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "config": config_descriptor,
        "layers": descriptors,
    }
    manifest_bytes = json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()
    manifest_descriptor, _ = write_blob(layout, manifest_bytes)
    manifest_descriptor["mediaType"] = OCI_MANIFEST
    index = {
        "schemaVersion": 2,
        "manifests": [manifest_descriptor],
    }
    (layout / "index.json").write_text(
        json.dumps(index, sort_keys=True, separators=(",", ":")), encoding="utf-8"
    )
    if corrupt_layer and first_layer_path is not None:
        content = first_layer_path.read_bytes()
        first_layer_path.write_bytes(bytes([content[0] ^ 1]) + content[1:])


class LayoutMaterializationTests(unittest.TestCase):
    def test_applies_whiteouts_before_additions_and_reports_deterministic_metadata(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            layout = root / "layout"
            make_layout(
                layout,
                [
                    make_layer(
                        [
                            ("etc/value", "file", "old"),
                            ("var/cache/stale", "file", "stale"),
                            ("opt/opaque/keep-out", "file", "remove"),
                            ("opt/opaque/sub/keep-out", "file", "remove"),
                        ]
                    ),
                    make_layer(
                        [
                            ("etc/value", "file", "new"),
                            ("var/cache/.wh.stale", "file", b""),
                            ("opt/opaque/.wh..wh..opq", "file", b""),
                            ("opt/opaque/added", "file", "present"),
                        ]
                    ),
                ],
            )

            first_metadata = materialize(layout, root / "rootfs-a")
            second_metadata = materialize(layout, root / "rootfs-b")
            first = root / "rootfs-a"

            self.assertEqual((first / "etc/value").read_text(), "new")
            self.assertFalse((first / "var/cache/stale").exists())
            self.assertFalse((first / "opt/opaque/keep-out").exists())
            self.assertFalse((first / "opt/opaque/sub").exists())
            self.assertEqual((first / "opt/opaque/added").read_text(), "present")
            self.assertIsInstance(first_metadata, dict)
            self.assertEqual(first_metadata, second_metadata)

    def test_verifies_gzip_blob_and_uncompressed_diff_id(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            layout = root / "layout"
            payload = make_layer([("compressed.txt", "file", "verified")])
            make_layout(
                layout,
                [payload],
                layer_media_type="application/vnd.oci.image.layer.v1.tar+gzip",
                gzip_layers=True,
            )

            materialize(layout, root / "rootfs")
            self.assertEqual((root / "rootfs/compressed.txt").read_text(), "verified")
            self.assertEqual((root / "rootfs").stat().st_mode & 0o777, 0o755)

    def test_rejects_compressed_tar_with_uncompressed_media_type(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            layout = root / "layout"
            uncompressed_tar = make_layer([("misdeclared.txt", "file", "rejected")])
            make_layout(layout, [gzip.compress(uncompressed_tar, mtime=0)])
            destination = root / "rootfs"

            with self.assertRaises(ValueError):
                materialize(layout, destination)
            self.assertFalse(destination.exists())

    def test_enforces_uncompressed_layer_size_limit(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            layout = root / "layout"
            payload = make_layer([("large-layer.txt", "file", "content")])
            make_layout(
                layout,
                [payload],
                layer_media_type="application/vnd.oci.image.layer.v1.tar+gzip",
                gzip_layers=True,
            )
            destination = root / "rootfs"

            with self.assertRaises(LayoutError):
                materialize(layout, destination, max_uncompressed_layer_size=1)
            self.assertFalse(destination.exists())

    def test_rejects_excessively_deep_archive_paths(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            layout = root / "layout"
            deep_path = "nested/" * 129 + "file.txt"
            make_layout(layout, [make_layer([(deep_path, "file", "rejected")])])
            destination = root / "rootfs"

            with self.assertRaises(ValueError):
                materialize(layout, destination)
            self.assertFalse(destination.exists())

    def test_rejects_hardlink_escape_device_nodes_and_oversized_members(self):
        cases = (
            (make_layer([("link", "hardlink", "../../outside")]), 1024),
            (make_layer([("device", "device", b"")]), 1024),
            (make_layer([("metadata", "pax", b"")]), 1024),
            (make_layer([("large", "file", b"four")]), 3),
        )
        for layer, member_limit in cases:
            with self.subTest(member_limit=member_limit), tempfile.TemporaryDirectory(
                dir=TEST_DIRECTORY
            ) as temporary:
                root = Path(temporary)
                layout = root / "layout"
                make_layout(layout, [layer])
                destination = root / "rootfs"

                with self.assertRaises(ValueError):
                    materialize(layout, destination, max_layer_member_size=member_limit)
                self.assertFalse(destination.exists())

    def test_lower_layer_directory_modes_do_not_block_later_layer_additions(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            layout = root / "layout"
            make_layout(
                layout,
                [
                    make_layer([("restricted", "locked-directory", b"")]),
                    make_layer([("restricted/later.txt", "file", "present")]),
                ],
            )

            materialize(layout, root / "rootfs")
            self.assertEqual((root / "rootfs/restricted/later.txt").read_text(), "present")
            self.assertEqual((root / "rootfs/restricted").stat().st_mode & 0o777, 0)

    def test_failed_publish_cleans_staging_with_restricted_directory_modes(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            layout = root / "layout"
            make_layout(layout, [make_layer([("restricted", "locked-directory", b"")])])
            destination = root / "rootfs"

            with patch.object(
                layout_module,
                "_publish_directory",
                side_effect=OSError("publish failed"),
            ):
                with self.assertRaises(LayoutError):
                    materialize(layout, destination)

            self.assertFalse(destination.exists())
            self.assertEqual(list(root.glob(".oci-rootfs-stage-*")), [])

    def test_rejects_corrupt_blob_and_descriptor_size_without_publishing(self):
        for corruption in ("digest", "size"):
            with self.subTest(corruption=corruption), tempfile.TemporaryDirectory(
                dir=TEST_DIRECTORY
            ) as temporary:
                root = Path(temporary)
                layout = root / "layout"
                make_layout(
                    layout,
                    [make_layer([("file", "file", "content")])],
                    corrupt_layer=corruption == "digest",
                    layer_size_delta=1 if corruption == "size" else 0,
                )

                destination = root / "published-rootfs"
                with self.assertRaises(LayoutError):
                    materialize(layout, destination)
                self.assertFalse(destination.exists())

    def test_rejects_malformed_config_and_unsupported_layer_media_type(self):
        cases = (
            {"config_updates": {"rootfs": {"type": "layers", "diff_ids": []}}},
            {"layer_media_type": "application/vnd.example.unknown.layer"},
        )
        for options in cases:
            with self.subTest(options=options), tempfile.TemporaryDirectory(
                dir=TEST_DIRECTORY
            ) as temporary:
                root = Path(temporary)
                layout = root / "layout"
                make_layout(layout, [make_layer([("file", "file", "content")])], **options)

                destination = root / "published-rootfs"
                with self.assertRaises(LayoutError):
                    materialize(layout, destination)
                self.assertFalse(destination.exists())

    def test_rejects_symlink_traversal_without_writing_outside_root(self):
        with tempfile.TemporaryDirectory(dir=TEST_DIRECTORY) as temporary:
            root = Path(temporary)
            outside = root / "outside"
            outside.mkdir()
            layout = root / "layout"
            make_layout(
                layout,
                [make_layer([("jump", "symlink", "../outside"), ("jump/pwned", "file", "bad")])],
            )

            destination = root / "published-rootfs"
            with self.assertRaises(ValueError):
                materialize(layout, destination)
            self.assertFalse((outside / "pwned").exists())
            self.assertFalse(destination.exists())


if __name__ == "__main__":
    unittest.main()
