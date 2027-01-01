"""Drive an actual Ansible stage in the disposable offline B1b fixture only."""

import argparse
import hashlib
import json
import os
import re
import stat
import subprocess
import tarfile
from pathlib import Path

from remote_only_package import DIRS, FILES, EvidenceError, inspect_archive


def fingerprint(root: Path) -> dict:
    result = {}
    for path in sorted(root.rglob("*")):
        info = path.lstat()
        name = path.relative_to(root).as_posix()
        if stat.S_ISDIR(info.st_mode):
            result[name] = ("directory", stat.S_IMODE(info.st_mode))
        elif stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
            result[name] = ("file", stat.S_IMODE(info.st_mode), hashlib.sha256(path.read_bytes()).hexdigest())
        else:
            raise EvidenceError("Unexpected staged resource")
    return result


def expected_fingerprint(archive: Path, manifest: dict) -> dict:
    # Fixture archive is stationary in the private export. Verify its exact
    # bytes before deriving member evidence; never execute a package member.
    observed = inspect_archive(archive, revision=manifest["revision"],
                               digest=manifest["package_sha256"], architecture=manifest["architecture"])
    if observed != manifest:
        raise EvidenceError("Manifest differs from the verified artifact")
    result = {name: ("directory", 0o755) for name in DIRS}
    with tarfile.open(archive, mode="r:gz") as package:
        for name, mode in FILES.items():
            stream = package.extractfile(name)
            if stream is None:
                raise EvidenceError("Missing verified member")
            with stream:
                result[name] = ("file", mode, hashlib.sha256(stream.read()).hexdigest())
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--workspace", type=Path, required=True)
    parser.add_argument("--playbook", type=Path, required=True)
    parser.add_argument("--controller-python", type=Path, required=True)
    parser.add_argument("--controller-source", choices=("installed", "bundled"), required=True)
    parser.add_argument("--controller-core", required=True)
    args = parser.parse_args()
    if not re.fullmatch(r"[0-9]+[.][0-9]+([.][0-9]+)?", args.controller_core):
        raise EvidenceError("Invalid controller evidence")
    if os.geteuid() == 0:
        raise EvidenceError("Disposable stage must not run as root")
    package = args.bundle / "remote-only.tar.gz"
    manifest = json.loads((args.bundle / "remote-only.json").read_text(encoding="utf-8"))
    expected = expected_fingerprint(package, manifest)
    baseline = args.workspace / "prior-runtime"
    baseline.mkdir(mode=0o700)
    (baseline / "identity").write_bytes(b"synthetic prior receiver remains untouched\n")
    before = fingerprint(baseline)
    release = args.workspace / "release"
    variables = json.dumps({"lab_release_root": str(release), "lab_package_file": str(package)})
    command = [str(args.controller_python), "-I", "-B", "-m", "ansible.cli.playbook",
               "-i", "localhost,", str(args.playbook), "-e", variables]
    for run in range(2):
        completed = subprocess.run(command, check=True, timeout=180, text=True, stdout=subprocess.PIPE)
        print(completed.stdout, end="")
        if run == 1 and "changed=0" not in completed.stdout:
            raise EvidenceError("Repeated native stage was not a no-op")
        if fingerprint(release) != expected or fingerprint(baseline) != before:
            raise EvidenceError("Staged package or prior fixture differs from expected evidence")
    # Recheck the immutable source after the native stage. No claim of a live
    # broker, preserved actual connectivity, or admission is obtained here.
    if expected_fingerprint(package, manifest) != expected:
        raise EvidenceError("Source package changed during staging")
    print("remote-only B1b: independent package read-back, repeated stage unchanged, prior fixture unchanged")
    print("GWAY_STAGE_RECEIPT " + json.dumps({"controller": {"source": args.controller_source, "core": args.controller_core}, "revision": manifest["revision"], "package_sha256": manifest["package_sha256"], "installer_uid": os.geteuid(), "stage_verified": True, "repeat_noop": True}, sort_keys=True))


if __name__ == "__main__":
    main()
