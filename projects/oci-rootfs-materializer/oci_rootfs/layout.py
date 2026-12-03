"""Read and materialize a deliberately small, local-only OCI image subset."""

from __future__ import annotations

import ctypes
import errno
import gzip
import hashlib
import json
import os
import re
import stat
import tarfile
import tempfile
import zlib
from pathlib import Path
from typing import Any, BinaryIO

from .layers import apply_directory_modes, apply_layer


OCI_MANIFEST = "application/vnd.oci.image.manifest.v1+json"
OCI_INDEX = "application/vnd.oci.image.index.v1+json"
OCI_CONFIG = "application/vnd.oci.image.config.v1+json"
OCI_LAYER_TAR = "application/vnd.oci.image.layer.v1.tar"
OCI_LAYER_GZIP = "application/vnd.oci.image.layer.v1.tar+gzip"
_DIGEST = re.compile(r"sha256:[0-9a-f]{64}\Z")
_JSON_LIMIT = 16 * 1024 * 1024


class LayoutError(ValueError):
    """Raised when an OCI layout or one of its referenced blobs is invalid."""


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise LayoutError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def _reject_json_constant(value: str) -> None:
    raise LayoutError(f"invalid JSON constant: {value}")


def _read_json(stream: BinaryIO, label: str, limit: int = _JSON_LIMIT) -> dict[str, Any]:
    raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise LayoutError(f"{label} exceeds the JSON size limit")
    try:
        value = json.loads(
            raw.decode("utf-8"),
            object_pairs_hook=_unique_object,
            parse_constant=_reject_json_constant,
        )
    except (UnicodeDecodeError, json.JSONDecodeError, RecursionError) as exc:
        raise LayoutError(f"{label} is not valid JSON") from exc
    if not isinstance(value, dict):
        raise LayoutError(f"{label} must contain a JSON object")
    return value


def _open_directory(path: os.PathLike[str] | str) -> int:
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_CLOEXEC", 0)
    flags |= getattr(os, "O_NOFOLLOW", 0)
    try:
        return os.open(path, flags)
    except OSError as exc:
        raise LayoutError(f"cannot open OCI layout directory: {exc}") from exc


def _open_at(directory_fd: int, name: str, *, directory: bool = False) -> int:
    flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    if directory:
        flags |= getattr(os, "O_DIRECTORY", 0)
    else:
        flags |= getattr(os, "O_NONBLOCK", 0)
    try:
        fd = os.open(name, flags, dir_fd=directory_fd)
    except OSError as exc:
        raise LayoutError(f"cannot open OCI layout entry {name!r}: {exc}") from exc
    mode = os.fstat(fd).st_mode
    if directory and not stat.S_ISDIR(mode):
        os.close(fd)
        raise LayoutError(f"OCI layout entry {name!r} is not a directory")
    if not directory and not stat.S_ISREG(mode):
        os.close(fd)
        raise LayoutError(f"OCI layout entry {name!r} is not a regular file")
    return fd


def _json_at(directory_fd: int, name: str) -> dict[str, Any]:
    fd = _open_at(directory_fd, name)
    with os.fdopen(fd, "rb") as stream:
        return _read_json(stream, name)


def _descriptor(
    value: Any,
    *,
    allowed_media_types: set[str],
    max_blob_size: int,
    label: str,
) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise LayoutError(f"{label} descriptor must be an object")
    media_type = value.get("mediaType")
    digest = value.get("digest")
    size = value.get("size")
    if not isinstance(media_type, str) or media_type not in allowed_media_types:
        raise LayoutError(f"unsupported {label} media type: {media_type!r}")
    if not isinstance(digest, str) or _DIGEST.fullmatch(digest) is None:
        raise LayoutError(f"{label} descriptor must use a SHA-256 digest")
    if type(size) is not int or size < 0 or size > max_blob_size:
        raise LayoutError(f"{label} descriptor has an invalid or oversized blob size")
    return {"mediaType": media_type, "digest": digest, "size": size}


def _blob_fd(blobs_fd: int, descriptor: dict[str, Any]) -> int:
    digest_hex = descriptor["digest"].split(":", 1)[1]
    fd = _open_at(blobs_fd, digest_hex)
    actual_size = os.fstat(fd).st_size
    if actual_size != descriptor["size"]:
        os.close(fd)
        raise LayoutError(f"blob size mismatch for {descriptor['digest']}")
    return fd


def _verified_json_blob(blobs_fd: int, descriptor: dict[str, Any], label: str) -> dict[str, Any]:
    fd = _blob_fd(blobs_fd, descriptor)
    digest = hashlib.sha256()
    chunks: list[bytes] = []
    total = 0
    with os.fdopen(fd, "rb") as stream:
        while True:
            chunk = stream.read(64 * 1024)
            if not chunk:
                break
            total += len(chunk)
            if total > _JSON_LIMIT:
                raise LayoutError(f"{label} exceeds the JSON size limit")
            digest.update(chunk)
            chunks.append(chunk)
    if digest.hexdigest() != descriptor["digest"].split(":", 1)[1]:
        raise LayoutError(f"SHA-256 digest mismatch for {label}")
    try:
        value = json.loads(
            b"".join(chunks).decode("utf-8"),
            object_pairs_hook=_unique_object,
            parse_constant=_reject_json_constant,
        )
    except (UnicodeDecodeError, json.JSONDecodeError, RecursionError) as exc:
        raise LayoutError(f"{label} is not valid JSON") from exc
    if not isinstance(value, dict):
        raise LayoutError(f"{label} must contain a JSON object")
    return value


def _verified_layer(
    blobs_fd: int,
    descriptor: dict[str, Any],
    diff_id: str,
    staging_path: str,
    max_uncompressed_layer_size: int,
) -> tuple[BinaryIO, str]:
    """Verify the content-addressed blob and uncompressed OCI diff ID."""
    compressed_fd = _blob_fd(blobs_fd, descriptor)
    try:
        raw_layer = tempfile.TemporaryFile(mode="w+b", dir=staging_path)
    except Exception:
        os.close(compressed_fd)
        raise
    blob_digest = hashlib.sha256()
    blob_size = 0
    try:
        with os.fdopen(compressed_fd, "rb") as source:
            while True:
                chunk = source.read(128 * 1024)
                if not chunk:
                    break
                blob_size += len(chunk)
                blob_digest.update(chunk)
                raw_layer.write(chunk)
        expected_blob_digest = descriptor["digest"].split(":", 1)[1]
        if blob_size != descriptor["size"] or blob_digest.hexdigest() != expected_blob_digest:
            raise LayoutError(f"blob digest or size mismatch for {descriptor['digest']}")
        if descriptor["mediaType"] == OCI_LAYER_TAR and blob_size > max_uncompressed_layer_size:
            raise LayoutError("uncompressed layer exceeds the configured limit")

        raw_layer.seek(0)
        if descriptor["mediaType"] == OCI_LAYER_GZIP:
            uncompressed = tempfile.TemporaryFile(mode="w+b", dir=staging_path)
            diff_digest = hashlib.sha256()
            uncompressed_size = 0
            try:
                with gzip.GzipFile(fileobj=raw_layer, mode="rb") as source:
                    while True:
                        chunk = source.read(128 * 1024)
                        if not chunk:
                            break
                        uncompressed_size += len(chunk)
                        if uncompressed_size > max_uncompressed_layer_size:
                            raise LayoutError("uncompressed layer exceeds the configured limit")
                        diff_digest.update(chunk)
                        uncompressed.write(chunk)
            except (OSError, EOFError, zlib.error) as exc:
                uncompressed.close()
                raise LayoutError(f"invalid gzip layer {descriptor['digest']}") from exc
            except LayoutError:
                uncompressed.close()
                raise
            compressed_layer = raw_layer
            raw_layer = uncompressed
            compressed_layer.close()
        else:
            raw_layer.seek(0)
            diff_digest = hashlib.sha256()
            while True:
                chunk = raw_layer.read(128 * 1024)
                if not chunk:
                    break
                diff_digest.update(chunk)
            raw_layer.seek(0)

        if diff_digest.hexdigest() != diff_id.split(":", 1)[1]:
            raise LayoutError(f"OCI diff ID mismatch for {descriptor['digest']}")
        raw_layer.seek(0)
        return raw_layer, diff_id
    except Exception:
        raw_layer.close()
        raise


def _read_layout_metadata(layout_fd: int) -> dict[str, Any]:
    layout = _json_at(layout_fd, "oci-layout")
    if layout.get("imageLayoutVersion") != "1.0.0":
        raise LayoutError("unsupported OCI image layout version")
    index = _json_at(layout_fd, "index.json")
    if type(index.get("schemaVersion")) is not int or index["schemaVersion"] != 2:
        raise LayoutError("OCI index schemaVersion must be 2")
    if index.get("mediaType", OCI_INDEX) != OCI_INDEX:
        raise LayoutError("unsupported OCI index media type")
    manifests = index.get("manifests")
    if not isinstance(manifests, list) or len(manifests) != 1:
        raise LayoutError("OCI index must declare exactly one image manifest")
    return manifests[0]


def _validate_config(config: dict[str, Any], layer_count: int) -> tuple[str, str, list[str]]:
    operating_system = config.get("os")
    architecture = config.get("architecture")
    if not isinstance(operating_system, str) or not operating_system:
        raise LayoutError("OCI config must declare a non-empty operating system")
    if not isinstance(architecture, str) or not architecture:
        raise LayoutError("OCI config must declare a non-empty architecture")
    rootfs = config.get("rootfs")
    if not isinstance(rootfs, dict) or rootfs.get("type") != "layers":
        raise LayoutError("OCI config rootfs.type must be 'layers'")
    diff_ids = rootfs.get("diff_ids")
    if not isinstance(diff_ids, list) or len(diff_ids) != layer_count:
        raise LayoutError("OCI config diff_ids must match the manifest layer count")
    for diff_id in diff_ids:
        if not isinstance(diff_id, str) or _DIGEST.fullmatch(diff_id) is None:
            raise LayoutError("OCI config diff_ids must use SHA-256 digests")
    return operating_system, architecture, diff_ids


def _remove_entry_at(parent_fd: int, name: str) -> None:
    try:
        info = os.stat(name, dir_fd=parent_fd, follow_symlinks=False)
    except FileNotFoundError:
        return
    if not stat.S_ISDIR(info.st_mode):
        os.unlink(name, dir_fd=parent_fd)
        return

    os.chmod(name, 0o700, dir_fd=parent_fd, follow_symlinks=False)
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0)
    child_fd = os.open(name, flags, dir_fd=parent_fd)
    try:
        os.fchmod(child_fd, 0o700)
        for child_name in os.listdir(child_fd):
            _remove_entry_at(child_fd, child_name)
    finally:
        os.close(child_fd)
    os.rmdir(name, dir_fd=parent_fd)


def _remove_tree(path: str) -> None:
    parent_path = os.path.dirname(path) or "."
    name = os.path.basename(path)
    try:
        parent_fd = os.open(
            parent_path,
            os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0),
        )
    except FileNotFoundError:
        return
    try:
        _remove_entry_at(parent_fd, name)
    finally:
        os.close(parent_fd)


def _publish_directory(parent_fd: int, source: str, destination: str) -> None:
    """Atomically rename a completed tree without replacing an existing path."""
    libc = ctypes.CDLL(None, use_errno=True)
    renameat2 = getattr(libc, "renameat2", None)
    if renameat2 is not None:
        renameat2.argtypes = [
            ctypes.c_int,
            ctypes.c_char_p,
            ctypes.c_int,
            ctypes.c_char_p,
            ctypes.c_uint,
        ]
        renameat2.restype = ctypes.c_int
        result = renameat2(
            parent_fd,
            os.fsencode(source),
            parent_fd,
            os.fsencode(destination),
            1,  # RENAME_NOREPLACE
        )
        if result == 0:
            return
        error_number = ctypes.get_errno()
        if error_number == errno.EEXIST:
            raise LayoutError("destination already exists")
        if error_number not in (errno.ENOSYS, errno.EINVAL):
            raise OSError(error_number, os.strerror(error_number))

    try:
        os.stat(destination, dir_fd=parent_fd, follow_symlinks=False)
    except FileNotFoundError:
        pass
    else:
        raise LayoutError("destination already exists")
    os.rename(source, destination, src_dir_fd=parent_fd, dst_dir_fd=parent_fd)


def materialize(
    layout_dir: os.PathLike[str] | str,
    destination: os.PathLike[str] | str,
    *,
    max_blob_size: int = 2 * 1024 * 1024 * 1024,
    max_layer_member_size: int = 1024 * 1024 * 1024,
    max_uncompressed_layer_size: int = 8 * 1024 * 1024 * 1024,
) -> dict[str, Any]:
    """Materialize a local OCI layout and atomically publish a new rootfs.

    Only a single OCI image manifest, OCI image config, and tar or gzip-tar
    layers are accepted. Destination must not already exist.
    """
    if type(max_blob_size) is not int or max_blob_size <= 0:
        raise ValueError("max_blob_size must be a positive integer")
    if type(max_layer_member_size) is not int or max_layer_member_size <= 0:
        raise ValueError("max_layer_member_size must be a positive integer")
    if type(max_uncompressed_layer_size) is not int or max_uncompressed_layer_size <= 0:
        raise ValueError("max_uncompressed_layer_size must be a positive integer")

    destination_path = Path(destination)
    parent_path = destination_path.parent
    if not destination_path.name or destination_path.name in {".", ".."}:
        raise ValueError("destination must name a directory")
    if not parent_path.is_dir():
        raise LayoutError("destination parent directory must already exist")
    if destination_path.exists() or destination_path.is_symlink():
        raise LayoutError("destination already exists")

    layout_fd = _open_directory(layout_dir)
    blobs_fd = -1
    staging_path: str | None = None
    staging_fd = -1
    try:
        blobs_fd = _open_at(layout_fd, "blobs", directory=True)
        sha256_fd = _open_at(blobs_fd, "sha256", directory=True)
        os.close(blobs_fd)
        blobs_fd = sha256_fd

        manifest_descriptor = _descriptor(
            _read_layout_metadata(layout_fd),
            allowed_media_types={OCI_MANIFEST},
            max_blob_size=max_blob_size,
            label="manifest",
        )
        manifest = _verified_json_blob(blobs_fd, manifest_descriptor, "image manifest")
        if type(manifest.get("schemaVersion")) is not int or manifest["schemaVersion"] != 2:
            raise LayoutError("OCI manifest schemaVersion must be 2")
        if manifest.get("mediaType", OCI_MANIFEST) != OCI_MANIFEST:
            raise LayoutError("unsupported OCI manifest media type")

        config_descriptor = _descriptor(
            manifest.get("config"),
            allowed_media_types={OCI_CONFIG},
            max_blob_size=max_blob_size,
            label="config",
        )
        layer_values = manifest.get("layers")
        if not isinstance(layer_values, list):
            raise LayoutError("OCI manifest layers must be an array")
        layer_descriptors = [
            _descriptor(
                value,
                allowed_media_types={OCI_LAYER_TAR, OCI_LAYER_GZIP},
                max_blob_size=max_blob_size,
                label=f"layer {index}",
            )
            for index, value in enumerate(layer_values)
        ]
        config = _verified_json_blob(blobs_fd, config_descriptor, "image config")
        operating_system, architecture, diff_ids = _validate_config(config, len(layer_descriptors))

        parent_fd = _open_directory(parent_path)
        try:
            stage_name = f".oci-rootfs-stage-{os.getpid()}-{os.urandom(8).hex()}"
            os.mkdir(stage_name, mode=0o700, dir_fd=parent_fd)
            staging_path = str(parent_path / stage_name)
            staging_fd = _open_at(parent_fd, stage_name, directory=True)
            layer_reports: list[dict[str, Any]] = []
            directory_modes: dict[str, tuple[int, float]] = {}
            for descriptor, diff_id in zip(layer_descriptors, diff_ids):
                layer_stream, _ = _verified_layer(
                    blobs_fd,
                    descriptor,
                    diff_id,
                    staging_path,
                    max_uncompressed_layer_size,
                )
                with layer_stream:
                    entries = apply_layer(
                        layer_stream,
                        staging_fd,
                        max_member_size=max_layer_member_size,
                        directory_modes=directory_modes,
                    )
                layer_reports.append(
                    {
                        "digest": descriptor["digest"],
                        "mediaType": descriptor["mediaType"],
                        "entries": entries,
                    }
                )

            apply_directory_modes(staging_fd, directory_modes)
            if "" not in directory_modes:
                os.fchmod(staging_fd, 0o755)
            os.fsync(staging_fd)
            os.close(staging_fd)
            staging_fd = -1
            _publish_directory(parent_fd, stage_name, destination_path.name)
            staging_path = None
        finally:
            os.close(parent_fd)

        return {
            "manifest": manifest_descriptor["digest"],
            "os": operating_system,
            "architecture": architecture,
            "layers": layer_reports,
        }
    except LayoutError:
        raise
    except (OSError, EOFError, tarfile.TarError, zlib.error) as exc:
        raise LayoutError(f"OCI materialization failed: {exc}") from exc
    finally:
        try:
            if staging_fd >= 0:
                os.close(staging_fd)
            if staging_path is not None:
                _remove_tree(staging_path)
        finally:
            if blobs_fd >= 0:
                os.close(blobs_fd)
            os.close(layout_fd)
