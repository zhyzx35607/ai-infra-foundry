"""Securely apply one OCI tar layer to an already-open root directory.

The input must be a seekable binary stream.  It is read twice in streaming
mode: the first pass validates every entry and records whiteouts, and the
second pass applies those whiteouts before adding the layer's files.
"""

from __future__ import annotations

import errno
import math
import os
import stat
import tarfile
from typing import BinaryIO, TypeAlias


Metadata: TypeAlias = dict[str, str | int | float]


class LayerError(ValueError):
    """Raised when a layer uses unsafe paths or unsupported tar features."""


_CHUNK_SIZE = 1024 * 1024
_MAX_MEMBERS = 100_000
_MAX_PATH_COMPONENTS = 128
_MAX_PATH_LENGTH = 32_768
_DIR_FLAGS = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0)
_FILE_FLAGS = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)


def apply_layer(
    layer_stream: BinaryIO,
    root_fd: int,
    *,
    max_member_size: int = 1 << 30,
    directory_modes: dict[str, tuple[int, float]] | None = None,
) -> list[Metadata]:
    """Apply a tar layer beneath ``root_fd`` and return sorted entry metadata.

    The stream position at entry is treated as the start of the archive and is
    restored between passes.  Directory traversal and mutations use only
    directory-relative operations with no-follow flags.  The returned records
    describe materialized archive entries, excluding whiteout markers.
    """
    if max_member_size < 0:
        raise ValueError("max_member_size must be non-negative")
    try:
        start = layer_stream.tell()
        layer_stream.seek(start)
    except (AttributeError, OSError, ValueError) as exc:
        raise LayerError("layer stream must be seekable") from exc

    own_directory_modes = directory_modes is None
    if directory_modes is None:
        directory_modes = {}

    whiteouts: list[tuple[str, str]] = []
    try:
        with tarfile.open(fileobj=layer_stream, mode="r|") as archive:
            count = 0
            for member in archive:
                count += 1
                if count > _MAX_MEMBERS:
                    raise LayerError("layer contains too many members")
                path = _member_path(member.name)
                _validate_member(member, path, max_member_size)
                if not path and not member.isdir():
                    raise LayerError("archive member resolves to the root")
                if path and _is_whiteout(_basename(path)) and not member.isreg():
                    raise LayerError(f"whiteout marker must be a regular file: {member.name!r}")
                if member.isreg() and path:
                    parent, basename = _parent_and_name(path)
                    if basename == ".wh..wh..opq":
                        if member.size != 0:
                            raise LayerError("opaque whiteout must be empty")
                        whiteouts.append(("opaque", parent))
                    elif basename.startswith(".wh."):
                        target = basename[4:]
                        if not target or target in (".", "..") or member.size != 0:
                            raise LayerError("invalid ordinary whiteout")
                        whiteouts.append(("remove", _join(parent, target)))
    except LayerError:
        raise
    except (tarfile.TarError, EOFError, OSError) as exc:
        raise LayerError(f"invalid tar layer: {exc}") from exc

    try:
        layer_stream.seek(start)
    except (AttributeError, OSError, ValueError) as exc:
        raise LayerError("layer stream must be seekable") from exc

    for kind, path in whiteouts:
        if kind == "opaque":
            directory_fd = _open_directory(
                root_fd,
                path,
                create=False,
                directory_modes=directory_modes,
                make_writable=True,
            )
            if directory_fd is not None:
                try:
                    _clear_directory(directory_fd)
                finally:
                    os.close(directory_fd)
            _forget_directory_metadata(directory_modes, path, descendants_only=True)
        else:
            _remove_path(root_fd, path, directory_modes=directory_modes)
            _forget_directory_metadata(directory_modes, path)

    records: dict[str, Metadata] = {}
    try:
        with tarfile.open(fileobj=layer_stream, mode="r|") as archive:
            for member in archive:
                path = _member_path(member.name)
                if member.isreg() and path and _is_whiteout(_basename(path)):
                    continue
                record = _apply_member(archive, member, path, root_fd, directory_modes)
                if record is not None:
                    records[path] = record
    except LayerError:
        raise
    except (tarfile.TarError, EOFError, OSError) as exc:
        raise LayerError(f"could not apply tar layer: {exc}") from exc

    # Keep all directories traversable until the caller has applied every
    # layer. A caller applying just one layer gets its directory modes now.
    if own_directory_modes:
        apply_directory_modes(root_fd, directory_modes)

    return [records[path] for path in sorted(records)]


def apply_directory_modes(root_fd: int, directory_modes: dict[str, tuple[int, float]]) -> None:
    """Restore final directory modes after all layers have been applied.

    Pass the same ``directory_modes`` mapping to every ``apply_layer`` call,
    then call this function once. Directories stay mode 0700 in the meantime
    so later layers can traverse them without elevated privileges.
    """
    for path in sorted(directory_modes, key=lambda value: (-value.count("/"), value)):
        if not path:
            continue
        parent = _open_parent(
            root_fd,
            path,
            create=False,
            directory_modes=directory_modes,
            make_writable=True,
        )
        if parent is None:
            continue
        parent_fd, basename = parent
        try:
            try:
                info = os.stat(basename, dir_fd=parent_fd, follow_symlinks=False)
            except FileNotFoundError:
                continue
            if not stat.S_ISDIR(info.st_mode):
                continue
            mode, mtime = directory_modes[path]
            os.chmod(basename, mode, dir_fd=parent_fd, follow_symlinks=False)
            os.utime(basename, (mtime, mtime), dir_fd=parent_fd, follow_symlinks=False)
        finally:
            os.close(parent_fd)
    if "" in directory_modes:
        mode, mtime = directory_modes[""]
        os.fchmod(root_fd, mode)
        os.utime(root_fd, (mtime, mtime))


def _validate_member(member: tarfile.TarInfo, path: str, max_member_size: int) -> None:
    if member.size < 0 or member.size > max_member_size:
        raise LayerError(f"member exceeds size limit: {member.name!r}")
    if not math.isfinite(float(member.mtime)) or abs(float(member.mtime)) > 2**40:
        raise LayerError(f"invalid modification time: {member.name!r}")
    sparse = getattr(member, "sparse", None)
    if sparse:
        raise LayerError(f"sparse members are unsupported: {member.name!r}")
    unsupported_pax_prefixes = ("GNU.sparse", "SCHILY.", "LIBARCHIVE.xattr.")
    if any(key.startswith(unsupported_pax_prefixes) for key in member.pax_headers):
        raise LayerError(f"unsupported pax feature: {member.name!r}")

    if member.isreg():
        return
    if member.isdir() or member.issym() or member.islnk():
        if member.size != 0:
            raise LayerError(f"non-file member has a payload: {member.name!r}")
        if member.issym():
            if "\x00" in member.linkname:
                raise LayerError(f"invalid symbolic link: {member.name!r}")
        elif member.islnk():
            _member_path(member.linkname)
        return
    raise LayerError(f"unsupported tar member type: {member.name!r}")


def _member_path(name: str) -> str:
    if (
        len(name) > _MAX_PATH_LENGTH
        or "\x00" in name
        or "\\" in name
        or name.startswith("/")
    ):
        raise LayerError(f"unsafe archive path: {name!r}")
    components = [part for part in name.split("/") if part not in ("", ".")]
    if any(part == ".." for part in components):
        raise LayerError(f"unsafe archive path: {name!r}")
    if len(components) > _MAX_PATH_COMPONENTS:
        raise LayerError(f"archive path has too many components: {name!r}")
    return "/".join(components)


def _parent_and_name(path: str) -> tuple[str, str]:
    parent, _, basename = path.rpartition("/")
    return parent, basename


def _basename(path: str) -> str:
    return path.rpartition("/")[2]


def _join(parent: str, name: str) -> str:
    return f"{parent}/{name}" if parent else name


def _is_whiteout(basename: str) -> bool:
    return basename == ".wh..wh..opq" or basename.startswith(".wh.")


def _open_directory(
    root_fd: int,
    path: str,
    *,
    create: bool,
    directory_modes: dict[str, tuple[int, float]] | None = None,
    make_writable: bool = False,
) -> int | None:
    current_fd = os.dup(root_fd)
    if not path:
        return current_fd
    prefix = ""
    try:
        for component in path.split("/"):
            try:
                info = os.stat(component, dir_fd=current_fd, follow_symlinks=False)
            except FileNotFoundError:
                if not create:
                    os.close(current_fd)
                    return None
                try:
                    os.mkdir(component, 0o700, dir_fd=current_fd)
                except FileExistsError:
                    pass
                info = os.stat(component, dir_fd=current_fd, follow_symlinks=False)
                if stat.S_ISDIR(info.st_mode) and directory_modes is not None:
                    directory_modes.setdefault(_join(prefix, component), (0o755, 0.0))
            except OSError as exc:
                if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                    raise LayerError(
                        f"path traverses a non-directory or symlink: {path!r}"
                    ) from exc
                raise
            if stat.S_ISDIR(info.st_mode) and (create or make_writable):
                if directory_modes is not None:
                    directory_modes.setdefault(
                        _join(prefix, component),
                        (stat.S_IMODE(info.st_mode), float(info.st_mtime)),
                    )
                os.chmod(component, 0o700, dir_fd=current_fd, follow_symlinks=False)
            try:
                next_fd = os.open(component, _DIR_FLAGS, dir_fd=current_fd)
            except OSError as exc:
                if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                    raise LayerError(
                        f"path traverses a non-directory or symlink: {path!r}"
                    ) from exc
                raise
            os.close(current_fd)
            current_fd = next_fd
            prefix = _join(prefix, component)
        return current_fd
    except BaseException:
        try:
            os.close(current_fd)
        except OSError:
            pass
        raise


def _open_parent(
    root_fd: int,
    path: str,
    *,
    create: bool,
    directory_modes: dict[str, tuple[int, float]] | None = None,
    make_writable: bool = False,
) -> tuple[int, str] | None:
    parent, basename = _parent_and_name(path)
    parent_fd = _open_directory(
        root_fd,
        parent,
        create=create,
        directory_modes=directory_modes,
        make_writable=make_writable,
    )
    if parent_fd is None:
        return None
    return parent_fd, basename


def _remove_path(
    root_fd: int,
    path: str,
    *,
    directory_modes: dict[str, tuple[int, float]] | None = None,
) -> None:
    if not path:
        return
    located = _open_parent(
        root_fd,
        path,
        create=False,
        directory_modes=directory_modes,
        make_writable=True,
    )
    if located is None:
        return
    parent_fd, basename = located
    try:
        _remove_at(parent_fd, basename)
    finally:
        os.close(parent_fd)


def _remove_at(parent_fd: int, name: str) -> None:
    try:
        info = os.stat(name, dir_fd=parent_fd, follow_symlinks=False)
    except FileNotFoundError:
        return
    if stat.S_ISDIR(info.st_mode):
        os.chmod(name, 0o700, dir_fd=parent_fd, follow_symlinks=False)
        child_fd = os.open(name, _DIR_FLAGS, dir_fd=parent_fd)
        try:
            _clear_directory(child_fd)
        finally:
            os.close(child_fd)
        os.rmdir(name, dir_fd=parent_fd)
    else:
        os.unlink(name, dir_fd=parent_fd)


def _clear_directory(directory_fd: int) -> None:
    for name in os.listdir(directory_fd):
        _remove_at(directory_fd, name)


def _ensure_parent(
    root_fd: int,
    path: str,
    directory_modes: dict[str, tuple[int, float]],
) -> tuple[int, str]:
    located = _open_parent(root_fd, path, create=True, directory_modes=directory_modes)
    assert located is not None
    return located


def _apply_member(
    archive: tarfile.TarFile,
    member: tarfile.TarInfo,
    path: str,
    root_fd: int,
    directory_metadata: dict[str, tuple[int, float]],
) -> Metadata | None:
    if not path:
        if member.isdir():
            mode = member.mode & 0o777
            mtime = float(member.mtime)
            directory_metadata[""] = (mode, mtime)
            os.fchmod(root_fd, 0o700)
            return {"path": ".", "type": "directory", "size": 0, "mode": mode, "mtime": mtime}
        raise LayerError("archive member resolves to the root")

    mode = member.mode & 0o777
    mtime = float(member.mtime)
    if member.isdir():
        parent_fd, basename = _ensure_parent(root_fd, path, directory_metadata)
        try:
            try:
                info = os.stat(basename, dir_fd=parent_fd, follow_symlinks=False)
            except FileNotFoundError:
                info = None
            if info is not None and not stat.S_ISDIR(info.st_mode):
                _forget_directory_metadata(directory_metadata, path)
                _remove_at(parent_fd, basename)
                info = None
            if info is None:
                os.mkdir(basename, 0o700, dir_fd=parent_fd)
            else:
                directory_metadata.setdefault(
                    path,
                    (stat.S_IMODE(info.st_mode), float(info.st_mtime)),
                )
                os.chmod(basename, 0o700, dir_fd=parent_fd, follow_symlinks=False)
            directory_metadata[path] = (mode, mtime)
        finally:
            os.close(parent_fd)
        return {"path": path, "type": "directory", "size": 0, "mode": mode, "mtime": mtime}

    if member.issym():
        _forget_directory_metadata(directory_metadata, path)
        parent_fd, basename = _ensure_parent(root_fd, path, directory_metadata)
        try:
            _remove_at(parent_fd, basename)
            os.symlink(member.linkname, basename, dir_fd=parent_fd)
            os.utime(basename, (mtime, mtime), dir_fd=parent_fd, follow_symlinks=False)
        finally:
            os.close(parent_fd)
        return {"path": path, "type": "symlink", "size": 0, "mode": mode, "mtime": mtime}

    if member.islnk():
        _forget_directory_metadata(directory_metadata, path)
        source_path = _member_path(member.linkname)
        if not source_path or source_path == path:
            raise LayerError(f"invalid hard link target: {member.linkname!r}")
        source = _open_parent(
            root_fd,
            source_path,
            create=False,
            directory_modes=directory_metadata,
            make_writable=True,
        )
        if source is None:
            raise LayerError(f"hard link target does not exist: {member.linkname!r}")
        source_fd, source_name = source
        try:
            source_info = os.stat(source_name, dir_fd=source_fd, follow_symlinks=False)
            if not stat.S_ISREG(source_info.st_mode):
                raise LayerError(f"hard link target is not a regular file: {member.linkname!r}")
            parent_fd, basename = _ensure_parent(root_fd, path, directory_metadata)
            try:
                _remove_at(parent_fd, basename)
                os.link(
                    source_name,
                    basename,
                    src_dir_fd=source_fd,
                    dst_dir_fd=parent_fd,
                    follow_symlinks=False,
                )
            finally:
                os.close(parent_fd)
        except FileNotFoundError as exc:
            raise LayerError(f"hard link target does not exist: {member.linkname!r}") from exc
        finally:
            os.close(source_fd)
        return {"path": path, "type": "hardlink", "size": 0, "mode": mode, "mtime": mtime}

    if not member.isreg():
        raise LayerError(f"unsupported tar member type: {member.name!r}")

    _forget_directory_metadata(directory_metadata, path)
    parent_fd, basename = _ensure_parent(root_fd, path, directory_metadata)
    try:
        _remove_at(parent_fd, basename)
        file_fd = os.open(basename, _FILE_FLAGS, mode or 0o644, dir_fd=parent_fd)
        try:
            source = archive.extractfile(member)
            if source is None:
                raise LayerError(f"could not read file payload: {member.name!r}")
            remaining = member.size
            with source:
                while remaining:
                    chunk = source.read(min(_CHUNK_SIZE, remaining))
                    if not chunk:
                        raise LayerError(f"truncated file payload: {member.name!r}")
                    view = memoryview(chunk)
                    while view:
                        written = os.write(file_fd, view)
                        if written <= 0:
                            raise LayerError(f"could not write file payload: {member.name!r}")
                        view = view[written:]
                    remaining -= len(chunk)
            os.fchmod(file_fd, mode)
            os.utime(file_fd, (mtime, mtime))
        finally:
            os.close(file_fd)
    finally:
        os.close(parent_fd)
    return {"path": path, "type": "file", "size": member.size, "mode": mode, "mtime": mtime}


def _forget_directory_metadata(
    directory_metadata: dict[str, tuple[int, float]],
    path: str,
    *,
    descendants_only: bool = False,
) -> None:
    for directory_path in list(directory_metadata):
        exact_match = directory_path == path and not descendants_only
        descendant_match = directory_path.startswith(f"{path}/") if path else bool(directory_path)
        if exact_match or descendant_match:
            del directory_metadata[directory_path]
