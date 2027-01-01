"""B1c2 packaged broker lifecycle in a disconnected disposable guest only."""
import hashlib
import json
import os
import re
import sqlite3
import stat
import subprocess
import sys
import time
import urllib.request
from contextlib import closing
from pathlib import Path

from remote_only_stage import expected_fingerprint, fingerprint

ROOT = Path("/var/lib/gway-native-fixture")
BUNDLE = ROOT / "export/bundle"
PLAYS = ROOT / "export/deployment-labs/remote-only"
UNIT = "gway-remote-rust-pilot.service"
SOCKET = Path("/run/gway-remote-rust-pilot/requests.sock")
LEDGER = Path("/var/lib/gway-remote-rust-pilot/ledger.sqlite")
RECEIPT = ROOT / "phase.json"
PRIOR = "gway-native-prior-fixture.service"


def run(*args, **kwargs):
    return subprocess.run(args, check=True, timeout=120, **kwargs)


def output(*args):
    return run(*args, stdout=subprocess.PIPE, text=True).stdout.strip()


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def prior():
    assert output("systemctl", "is-active", PRIOR) == "active"
    pid = output("systemctl", "show", "-p", "MainPID", "--value", PRIOR)
    # The only network path used is a local synthetic loopback listener.
    with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
        "http://127.0.0.1:18765/identity", timeout=4
    ) as response:
        assert response.read(128) == b"prior receiver fixture\n"
    return pid, digest(Path("/etc/systemd/system") / PRIOR)


def native(controller, play, variables=None):
    args = [controller, "-I", "-B", "-m", "ansible.cli.playbook",
            "-i", "localhost,", str(PLAYS / play)]
    if variables:
        args += ["-e", json.dumps(variables)]
    result = run(*args, stdout=subprocess.PIPE, text=True)
    print(result.stdout, flush=True)
    return result.stdout


def ready():
    for _ in range(200):
        if SOCKET.is_socket():
            assert output("systemctl", "is-active", UNIT) == "active"
            assert stat.S_IMODE(SOCKET.stat().st_mode) == 0o660
            return
        time.sleep(0.05)
    raise RuntimeError("Packaged broker did not become ready")


def ledger_identity():
    assert LEDGER.is_file() and not LEDGER.is_symlink()
    with closing(sqlite3.connect(LEDGER.as_uri() + "?mode=ro", uri=True)) as db:
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert db.execute("PRAGMA foreign_key_check").fetchall() == []
        identity = db.execute("SELECT id FROM ledger_identity").fetchone()
        assert identity and len(identity[0]) == 32
        assert db.execute("SELECT count(*) FROM requests").fetchone() == (0,)
        return identity[0]


def save_receipt(data):
    with RECEIPT.open("x") as stream:
        json.dump(data, stream, sort_keys=True)
        stream.flush()
        os.fsync(stream.fileno())
    fd = os.open(ROOT, os.O_DIRECTORY | os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def package(controller):
    manifest = json.loads((BUNDLE / "remote-only.json").read_text())
    archive = BUNDLE / "remote-only.tar.gz"
    expected = expected_fingerprint(archive, manifest)
    variables = {"lab_release_root": str(ROOT / "staged"), "lab_package_file": str(archive)}
    native(controller, "stage.yml", variables)
    assert fingerprint(ROOT / "staged") == expected
    assert expected_fingerprint(archive, manifest) == expected
    return manifest


def verify_broker():
    for path in ("/usr/libexec/gway-remote-rust-pilot",
                 "/usr/lib/systemd/system/gway-remote-rust-pilot.service"):
        assert digest(Path(path)) == digest(ROOT / "staged" / path[1:])
    # The actual SSH unit is never installed or started.
    assert not Path("/usr/lib/systemd/system/gway-remote-rust-pilot-ssh.service").exists()


def main(controller, controller_source, controller_core):
    assert os.geteuid() == 0
    assert controller_source in ("installed", "bundled")
    assert re.fullmatch(r"[0-9]+[.][0-9]+([.][0-9]+)?", controller_core)
    assert set(Path("/sys/class/net").iterdir()) == {Path("/sys/class/net/lo")}
    controller_evidence = {"source": controller_source, "core": controller_core}
    assert "gway.fixture=remote-only-broker" in Path("/proc/cmdline").read_text().split()
    assert Path("/etc/gway-remote-rust-ci-only").read_text().strip() == "remote-only-broker"
    # Wait briefly for the independently started prerequisite fixture.
    for _ in range(50):
        try:
            baseline = prior()
            break
        except (OSError, subprocess.CalledProcessError):
            time.sleep(0.2)
    else:
        raise RuntimeError("Prior fixture not available")
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    manifest = package(controller)
    if not RECEIPT.exists():
        assert not LEDGER.exists()
        native(controller, "service-install.yml")
        ready()
        verify_broker()
        assert baseline == prior()
        assert "changed=0" in native(controller, "service-install.yml")
        assert baseline == prior()
        run("systemctl", "stop", UNIT)
        identity = ledger_identity()
        native(controller, "service-install.yml")
        ready()
        assert baseline == prior()
        run("systemctl", "kill", "--kill-who=main", "--signal=SIGKILL", UNIT)
        for _ in range(100):
            if not SOCKET.exists() and subprocess.run(
                ["systemctl", "is-active", "--quiet", UNIT], timeout=5
            ).returncode != 0:
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("Interrupted broker did not stop")
        assert ledger_identity() == identity and baseline == prior()
        run("systemctl", "reset-failed", UNIT)
        native(controller, "service-install.yml")
        ready()
        run("systemctl", "stop", UNIT)
        assert ledger_identity() == identity and baseline == prior()
        save_receipt({"boot": boot, "ledger": identity, "package": manifest, "prior": baseline[1],
                      "controller": controller_evidence, "installer_uid": os.geteuid()})
        print("GWAY_NATIVE_BROKER_BOOT_1: verified package, repeat, SIGKILL recovery, prior fixture", flush=True)
        run("systemctl", "reboot", "--no-block")
    else:
        receipt = json.loads(RECEIPT.read_text())
        assert receipt["boot"] != boot and receipt["package"] == manifest
        assert receipt["prior"] == baseline[1]
        assert receipt["controller"] == controller_evidence and receipt["installer_uid"] == os.geteuid()
        native(controller, "service-install.yml")
        ready()
        verify_broker()
        assert baseline == prior()
        native(controller, "service-rollback.yml")
        assert not SOCKET.exists()
        assert not Path("/usr/libexec/gway-remote-rust-pilot").exists()
        assert ledger_identity() == receipt["ledger"]
        assert baseline == prior()
        assert "changed=0" in native(controller, "service-rollback.yml")
        assert ledger_identity() == receipt["ledger"] and baseline == prior()
        print("GWAY_NATIVE_BROKER_BOOT_2: persistent ledger and native scoped rollback, prior fixture retained", flush=True)
        run("systemctl", "poweroff", "--no-block")


if __name__ == "__main__":
    main(*sys.argv[1:])
