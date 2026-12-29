"""CI-only fault injection for restoring a stopped broker under a persistent start assertion."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess


def require(ok, reason):
    if not ok:
        raise SystemExit(reason)


UNIT = "gway-remote-rust-pilot.service"
OFFICIAL = Path("/etc/systemd/system") / UNIT
VENDOR = Path("/usr/lib/systemd/system") / UNIT
GATE = OFFICIAL.parent / (UNIT + ".d") / "95-interrupted-rollback.conf"
EXECUTABLE = Path("/usr/libexec/gway-remote-rust-pilot")
CONFIG = Path("/etc/gway-remote-rust-pilot/broker.json")
PROFILE_DROPIN = Path("/run/systemd/system") / (UNIT + ".d") / "profile-fixture.conf"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def sync(directory):
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def unit_property(name):
    return subprocess.check_output(
        ["systemctl", "show", UNIT, "--property", name, "--value"], text=True,
    ).strip()


def installed_identity():
    machine = Path("/etc/machine-id").read_text().strip()
    require(len(machine) == 32 and all(c in "0123456789abcdef" for c in machine)
            and machine != "0" * 32, "missing boot-stable machine identity")
    fragment = Path(unit_property("FragmentPath"))
    require(fragment in (OFFICIAL, VENDOR), "unexpected effective broker unit path")
    info = fragment.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o022,
            "untrusted broker unit")
    return {
        "machine": machine,
        "unit": UNIT,
        "fragment_path": str(fragment),
        "fragment": digest(fragment),
        "executable": digest(EXECUTABLE),
    }


def write_private(path, data, mode=0o600):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, mode)
    with os.fdopen(fd, "wb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    sync(path.parent)


def arm(directory, legacy, profile, config):
    identity = installed_identity()
    marker = directory / "rollback-hold.json"
    require(not marker.exists() and not marker.is_symlink(), "pre-existing hold")
    require(directory.is_absolute() and str(directory.resolve()) == str(directory)
            and all(c.isascii() and (c.isalnum() or c in "/-_") for c in str(directory)),
            "unsupported hold path")
    require(not GATE.exists() and not GATE.is_symlink(), "pre-existing rollback assertion")
    GATE.parent.mkdir(mode=0o755, exist_ok=True)
    info = GATE.parent.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o022,
            "unsafe drop-in directory")
    sync(GATE.parent.parent)
    # The complete drop-in is durable before the marker activates it. Any
    # interruption before both are verified occurs before moving an image.
    write_private(GATE, f"[Unit]\nAssertPathExists=!{marker}\n".encode(), 0o644)
    st = GATE.lstat()
    evidence = dict(identity, legacy=legacy, profile=profile, config=config,
                    device=st.st_dev, inode=st.st_ino, gate=digest(GATE))
    write_private(marker, json.dumps(evidence, sort_keys=True).encode())


def check_gate(data):
    st = GATE.lstat()
    require(stat.S_ISREG(st.st_mode) and st.st_uid == 0 and not st.st_mode & 0o022
            and (st.st_dev, st.st_ino) == (data["device"], data["inode"])
            and digest(GATE) == data["gate"], "persistent start assertion missing or replaced")


def evidence(marker, legacy, profile):
    st = marker.lstat()
    require(stat.S_ISREG(st.st_mode) and st.st_uid == 0 and not st.st_mode & 0o077,
            "unsafe rollback provenance")
    data = json.loads(marker.read_text())
    require(all(data.get(key) == value for key, value in installed_identity().items()),
            "machine or installed broker changed")
    require((data["legacy"], data["profile"]) == (legacy, profile), "ledger provenance changed")
    return data


def held(directory, legacy, profile):
    data = evidence(directory / "rollback-hold.json", legacy, profile)
    check_gate(data)
    require(str(GATE) in unit_property("DropInPaths").split()
            and unit_property("NeedDaemonReload") == "no", "persistent assertion is not loaded")
    require(unit_property("ActiveState") in ("inactive", "failed"), "broker is not stopped")
    return data


def release(directory, legacy, profile):
    marker = directory / "rollback-hold.json"
    audit = directory / "rollback-released.json"
    require(not marker.is_symlink(), "unexpected hold link")
    if marker.exists():
        data = held(directory, legacy, profile)
        require(not audit.exists() and not audit.is_symlink(), "prior release record exists")
    else:
        data = evidence(audit, legacy, profile)
    require(matches(directory / "ledger.sqlite", legacy)
            and matches(directory / "profile-fixture.sqlite", profile)
            and digest(CONFIG) == data["config"]
            and not PROFILE_DROPIN.exists(),
            "legacy config or restored ledger does not match provenance")
    if marker.exists():
        os.rename(marker, audit)
        sync(directory)
    if GATE.exists() or GATE.is_symlink():
        check_gate(data)
        GATE.unlink()
        sync(GATE.parent)
    # The archived record is retained. If interrupted after renaming the
    # marker, the baseline is already verified and may start at the next boot.


def matches(path, expected):
    for suffix in ("-wal", "-shm", "-journal"):
        sidecar = path.with_name(path.name + suffix)
        require(not sidecar.exists() and not sidecar.is_symlink(), "unexpected ledger sidecar")
    if not path.exists():
        require(not path.is_symlink(), "unexpected dangling symlink")
        return False
    metadata = path.lstat()
    require(stat.S_ISREG(metadata.st_mode) and metadata.st_uid == 0
            and metadata.st_nlink == 1 and not metadata.st_mode & 0o077,
            "unsafe ledger image")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest() == expected


def restore(directory, legacy, profile, fault=None):
    current = directory / "ledger.sqlite"
    staged = directory / "legacy-fixture.sqlite"
    archive = directory / "profile-fixture.sqlite"
    held(directory, legacy, profile)
    metadata = directory.lstat()
    require(stat.S_ISDIR(metadata.st_mode) and metadata.st_uid == 0
            and not metadata.st_mode & 0o077 and legacy != profile, "unsafe rollback directory")
    lock = os.open(directory / ".remote-ledger-writer.lock", os.O_RDONLY | os.O_NOFOLLOW)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        parent = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            if matches(current, legacy):
                require(matches(archive, profile) and not staged.exists() and not staged.is_symlink(),
                        "inconsistent completed rollback")
                return
            if matches(current, profile):
                require(matches(staged, legacy) and not archive.exists() and not archive.is_symlink(),
                        "rollback would replace or lose history")
                os.rename(current, archive)
                os.fsync(parent)
                if fault == "archive":
                    os._exit(73)
            require(not current.exists() and not current.is_symlink()
                    and matches(archive, profile) and matches(staged, legacy),
                    "unrecognized ledger state; keep the broker inhibited")
            os.rename(staged, current)
            os.fsync(parent)
            if fault == "restore":
                os._exit(74)
            require(matches(current, legacy) and matches(archive, profile), "rollback verification failed")
        finally:
            os.close(parent)
    finally:
        os.close(lock)


if __name__ == "__main__":
    require(os.environ.get("CI") == "true" and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.geteuid() == 0, "requires a disposable hosted CI service")
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("legacy")
    parser.add_argument("profile")
    parser.add_argument("--fault", choices=["archive", "restore"])
    parser.add_argument("--arm", metavar="BASELINE_CONFIG_SHA256")
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    if args.arm:
        arm(args.directory, args.legacy, args.profile, args.arm)
    elif args.release:
        release(args.directory, args.legacy, args.profile)
    else:
        restore(args.directory, args.legacy, args.profile, args.fault)
