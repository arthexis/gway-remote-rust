"""Offline evidence reader for the reviewed Rust pilot archive (B1a).

This tool is a CI/laboratory check only. It never extracts or executes a
member, enrolls a node, installs a unit, or supplies an admission decision.
The expected digest must come from an independent reviewed artifact record.
"""

import argparse
import gzip
import hashlib
import io
import json
import re
import struct
import tarfile
import zlib
from pathlib import Path

MAX_ARCHIVE = 64 * 1024 * 1024
MAX_EXPANDED = 128 * 1024 * 1024
MAX_BINARY = 96 * 1024 * 1024
SHARE = "usr/share/gway-remote-rust-pilot"
BINARY = "usr/libexec/gway-remote-rust-pilot"
FILES = {
    BINARY: 0o755,
    "usr/lib/systemd/system/gway-remote-rust-pilot.service": 0o644,
    "usr/lib/systemd/system/gway-remote-rust-pilot-ssh.service": 0o644,
    **{f"{SHARE}/{name}": 0o644 for name in (
        "broker.json.example", "sshd_config.example", "pilot.md", "commit", "glibc-symbols"
    )},
}
DIRS = {str(parent) for name in FILES for parent in Path(name).parents if str(parent) != "."}
MACHINES = {"x86_64": 62, "aarch64": 183}


class EvidenceError(ValueError):
    """The artifact does not establish the expected evidence."""


def _read_bounded(path: Path, limit: int) -> bytes:
    with path.open("rb") as source:
        data = source.read(limit + 1)
    if not data or len(data) > limit:
        raise EvidenceError("Archive size outside evidence bounds")
    return data


def inspect_archive(path: Path, *, revision: str, digest: str, architecture: str) -> dict:
    if not re.fullmatch(r"[0-9a-f]{40}", revision) or not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise EvidenceError("Expected revision and digest must be canonical")
    if architecture not in MACHINES:
        raise EvidenceError("Unsupported architecture")
    compressed = _read_bounded(path, MAX_ARCHIVE)
    actual = hashlib.sha256(compressed).hexdigest()
    if actual != digest:
        raise EvidenceError("Archive digest mismatch")
    try:
        with gzip.GzipFile(fileobj=io.BytesIO(compressed), mode="rb") as stream:
            expanded = stream.read(MAX_EXPANDED + 1)
        if len(expanded) > MAX_EXPANDED:
            raise EvidenceError("Expanded archive exceeds evidence bounds")
        files = {}
        seen = set()
        with tarfile.open(fileobj=io.BytesIO(expanded), mode="r:") as archive:
            for member in archive:
                name = member.name
                if name in seen or len(seen) >= len(FILES) + len(DIRS):
                    raise EvidenceError("Duplicate or excessive archive members")
                seen.add(name)
                if member.uid != 0 or member.gid != 0 or member.mtime != 0 or member.pax_headers:
                    raise EvidenceError("Unexpected archive metadata")
                if name in DIRS:
                    if not member.isdir() or member.mode != 0o755 or member.size != 0:
                        raise EvidenceError("Unexpected directory metadata")
                    continue
                if name not in FILES or not member.isreg() or member.mode != FILES[name]:
                    raise EvidenceError("Unexpected archive member")
                maximum = MAX_BINARY if name == BINARY else 128 * 1024
                if not 0 < member.size <= maximum:
                    raise EvidenceError("Member size outside evidence bounds")
                stream = archive.extractfile(member)
                if stream is None:
                    raise EvidenceError("Missing member bytes")
                with stream:
                    content = stream.read(maximum + 1)
                if len(content) != member.size:
                    raise EvidenceError("Truncated member")
                files[name] = content
            end = archive.offset
        if seen != set(FILES) | DIRS or len(expanded) - end < 1024 or any(expanded[end:]):
            raise EvidenceError("Incomplete archive or nonzero trailing data")
    except (OSError, EOFError, tarfile.TarError, ValueError, zlib.error) as exc:
        if isinstance(exc, EvidenceError):
            raise
        raise EvidenceError("Malformed archive") from exc
    if files[f"{SHARE}/commit"] != revision.encode("ascii") + b"\n":
        raise EvidenceError("Packaged revision mismatch")
    elf = files[BINARY]
    if len(elf) < 64 or elf[:7] != b"\x7fELF\x02\x01\x01":
        raise EvidenceError("Expected ELF64 little-endian binary")
    if struct.unpack_from("<H", elf, 18)[0] != MACHINES[architecture]:
        raise EvidenceError("Packaged architecture mismatch")
    return {
        "schema_version": 1, "profile": "remote-only", "implementation": "rust",
        "recipe": "remote-only-rust-v1", "platform": "linux", "architecture": architecture,
        "revision": revision, "package_sha256": actual,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--digest", required=True)
    parser.add_argument("--architecture", required=True, choices=sorted(MACHINES))
    args = parser.parse_args()
    try:
        result = inspect_archive(args.archive, revision=args.revision, digest=args.digest,
                                 architecture=args.architecture)
    except (EvidenceError, OSError) as exc:
        parser.exit(2, f"Artifact evidence refused: {exc}\n")
    print(json.dumps(result, sort_keys=True, separators=(",", ":")))


if __name__ == "__main__":
    main()
