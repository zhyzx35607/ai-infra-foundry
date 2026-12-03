"""Build small, deterministic OCI layouts used by the project verifier."""

from __future__ import annotations

import hashlib
import io
import json
import tarfile
from pathlib import Path
from typing import Iterable


OCI_MANIFEST = "application/vnd.oci.image.manifest.v1+json"
OCI_CONFIG = "application/vnd.oci.image.config.v1+json"
OCI_LAYER = "application/vnd.oci.image.layer.v1.tar"


def _json_bytes(document: object) -> bytes:
    return (json.dumps(document, sort_keys=True, separators=(",", ":")) + "\n").encode()


def _descriptor(media_type: str, data: bytes) -> dict[str, object]:
    return {
        "mediaType": media_type,
        "digest": f"sha256:{hashlib.sha256(data).hexdigest()}",
        "size": len(data),
    }


def _add_file(archive: tarfile.TarFile, name: str, data: bytes) -> None:
    member = tarfile.TarInfo(name)
    member.size = len(data)
    member.mode = 0o644
    member.mtime = 0
    member.uid = 0
    member.gid = 0
    archive.addfile(member, io.BytesIO(data))


def _layer(entries: Iterable[tuple[str, bytes]]) -> bytes:
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for name, data in entries:
            _add_file(archive, name, data)
    return output.getvalue()


def _write_layout(path: Path, layers: list[bytes]) -> list[str]:
    blobs = path / "blobs" / "sha256"
    blobs.mkdir(parents=True)

    layer_descriptors = []
    diff_ids = []
    layer_digests = []
    for layer in layers:
        descriptor = _descriptor(OCI_LAYER, layer)
        digest = descriptor["digest"].split(":", 1)[1]
        (blobs / digest).write_bytes(layer)
        layer_descriptors.append(descriptor)
        diff_ids.append(descriptor["digest"])
        layer_digests.append(digest)

    config = _json_bytes({
        "architecture": "amd64",
        "os": "linux",
        "rootfs": {"type": "layers", "diff_ids": diff_ids},
    })
    config_descriptor = _descriptor(OCI_CONFIG, config)
    (blobs / config_descriptor["digest"].split(":", 1)[1]).write_bytes(config)

    manifest = _json_bytes({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "config": config_descriptor,
        "layers": layer_descriptors,
    })
    manifest_descriptor = _descriptor(OCI_MANIFEST, manifest)
    (blobs / manifest_descriptor["digest"].split(":", 1)[1]).write_bytes(manifest)

    (path / "oci-layout").write_bytes(_json_bytes({"imageLayoutVersion": "1.0.0"}))
    (path / "index.json").write_bytes(_json_bytes({
        "schemaVersion": 2,
        "manifests": [manifest_descriptor],
    }))
    return layer_digests


def create_valid_layout(path: Path, seed: int) -> dict[str, bytes]:
    """Create two layers exercising replacement, deletion, and opaque whiteouts."""
    token = hashlib.sha256(str(seed).encode()).hexdigest()[:12].encode()
    base = _layer([
        ("replace.txt", b"old contents\n"),
        ("delete.txt", b"remove me\n"),
        ("opaque/old.txt", b"old child\n"),
        ("opaque/remove.txt", b"old child to remove\n"),
        ("retained.txt", token),
    ])
    # Additions precede the whiteouts in the archive. OCI whiteouts must still
    # apply to the lower layer before same-layer additions are materialized.
    update = _layer([
        ("replace.txt", b"new contents\n"),
        ("opaque/new.txt", b"new child\n"),
        (".wh.replace.txt", b""),
        (".wh.delete.txt", b""),
        ("opaque/.wh..wh..opq", b""),
    ])
    _write_layout(path, [base, update])
    return {
        "replace.txt": b"new contents\n",
        "opaque/new.txt": b"new child\n",
        "retained.txt": token,
    }


def create_corrupt_layout(path: Path, seed: int) -> None:
    create_valid_layout(path, seed)
    index = json.loads((path / "index.json").read_text())
    manifest_digest = index["manifests"][0]["digest"].split(":", 1)[1]
    manifest = json.loads((path / "blobs" / "sha256" / manifest_digest).read_text())
    layer_digest = manifest["layers"][0]["digest"].split(":", 1)[1]
    layer_blob = path / "blobs" / "sha256" / layer_digest
    content = bytearray(layer_blob.read_bytes())
    content[0] ^= 0x01
    layer_blob.write_bytes(content)


def create_traversal_layout(path: Path) -> None:
    malicious = _layer([("../escaped-from-layer.txt", b"must not escape\n")])
    _write_layout(path, [malicious])
