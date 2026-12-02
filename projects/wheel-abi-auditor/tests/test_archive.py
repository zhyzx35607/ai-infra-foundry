from __future__ import annotations

import zipfile

import pytest

from wheel_abi_auditor.archive import (
    ArchiveLimits,
    ArchiveSafetyError,
    open_bounded_archive,
    read_member_bounded,
)


def make_zip(path, members):
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        for name, payload in members:
            archive.writestr(name, payload)


def test_bounded_archive_allows_normal_directory_entries_and_reads_member(tmp_path):
    path = tmp_path / "sample.whl"
    make_zip(path, [("sample/", b""), ("sample/module.py", b"safe")])

    with open_bounded_archive(path) as (archive, members):
        assert len(members) == 2
        assert read_member_bounded(archive, members[1], 4) == b"safe"


@pytest.mark.parametrize("name", ["../escape", "/absolute", "C:/outside", "a\\..\\b"])
def test_rejects_unsafe_member_paths(tmp_path, name):
    path = tmp_path / "unsafe.whl"
    make_zip(path, [(name, b"payload")])

    with pytest.raises(ArchiveSafetyError, match="unsafe member path"), open_bounded_archive(path):
        pass


def test_rejects_member_and_archive_resource_exhaustion(tmp_path):
    path = tmp_path / "large.whl"
    make_zip(path, [("payload", b"x" * 1000)])

    with (
        pytest.raises(ArchiveSafetyError, match="member .* limit"),
        open_bounded_archive(path, ArchiveLimits(max_member_bytes=100)),
    ):
        pass
    with (
        pytest.raises(ArchiveSafetyError, match="compression ratio"),
        open_bounded_archive(path, ArchiveLimits(max_compression_ratio=2)),
    ):
        pass


def test_member_read_cap_is_enforced(tmp_path):
    path = tmp_path / "data.whl"
    make_zip(path, [("payload", b"12345")])
    with (
        open_bounded_archive(path) as (archive, members),
        pytest.raises(ArchiveSafetyError, match="member .* limit"),
    ):
        read_member_bounded(archive, members[0], 4)
