"""Fixtures for the bounded archive evidence reader, no extraction or execution."""
import gzip
import hashlib
import io
import struct
import tarfile
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

from remote_only_package import BINARY, DIRS, FILES, SHARE, EvidenceError, inspect_archive

REV = "a" * 40


def fixture(*, machine=183, revision=REV, extra=None, omit=None, trailing=b"", mode=None):
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.GNU_FORMAT) as archive:
        for name in sorted(DIRS):
            info = tarfile.TarInfo(name)
            info.type, info.mode = tarfile.DIRTYPE, 0o755
            archive.addfile(info)
        for name, permissions in FILES.items():
            if name == omit:
                continue
            content = b"fixture\n"
            if name == BINARY:
                binary = bytearray(64)
                binary[:7] = b"\x7fELF\x02\x01\x01"
                struct.pack_into("<H", binary, 18, machine)
                content = bytes(binary)
            elif name == f"{SHARE}/commit":
                content = (revision + "\n").encode()
            info = tarfile.TarInfo(name)
            info.mode = mode if name == BINARY and mode is not None else permissions
            info.size = len(content)
            archive.addfile(info, io.BytesIO(content))
        if extra is not None:
            archive.addfile(extra)
    return gzip.compress(raw.getvalue() + trailing, mtime=0)


class PackageEvidenceTest(unittest.TestCase):
    def run_fixture(self, archived, *, digest=None, arch="aarch64"):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "artifact.tar.gz"
            source.write_bytes(archived)
            result = inspect_archive(source, revision=REV,
                                     digest=digest or hashlib.sha256(archived).hexdigest(),
                                     architecture=arch)
            self.assertEqual(list(Path(directory).iterdir()), [source])
            self.assertEqual(source.read_bytes(), archived)
            return result

    def test_exact_manifest(self):
        archived = fixture()
        result = self.run_fixture(archived)
        self.assertEqual(result, {"schema_version": 1, "profile": "remote-only", "implementation": "rust",
                                  "recipe": "remote-only-rust-v1", "platform": "linux", "architecture": "aarch64",
                                  "revision": REV, "package_sha256": hashlib.sha256(archived).hexdigest()})
        self.assertEqual(self.run_fixture(fixture(machine=62), arch="x86_64")["architecture"], "x86_64")

    def test_refuses_mismatched_digest_revision_and_architecture(self):
        for archived, kwargs in [(fixture(), {"digest": "b" * 64}),
                                 (fixture(revision="c" * 40), {}),
                                 (fixture(machine=62), {})]:
            with self.subTest(kwargs=kwargs), self.assertRaises(EvidenceError):
                self.run_fixture(archived, **kwargs)

    def test_unexpected_member_or_duplicate(self):
        for name in ("unrelated", BINARY, "usr/extra"):
            info = tarfile.TarInfo(name)
            with self.subTest(name=name), self.assertRaises(EvidenceError):
                self.run_fixture(fixture(extra=info))

    def test_compressed_and_expanded_limits(self):
        archived = fixture()
        for setting in ("MAX_ARCHIVE", "MAX_EXPANDED"):
            with self.subTest(setting=setting), patch(f"remote_only_package.{setting}", 32):
                with self.assertRaises(EvidenceError):
                    self.run_fixture(archived)

    def test_missing_permission_trailing_and_truncation(self):
        for archived in (fixture(omit=BINARY), fixture(mode=0o4755), fixture(trailing=b"x"), fixture()[:-8]):
            with self.assertRaises(EvidenceError):
                self.run_fixture(archived)


if __name__ == "__main__":
    unittest.main()
