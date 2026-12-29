"""Synthetic systemd reboot test. Runs only inside the disposable guest."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys

ROOT = Path("/var/lib/gway-rollback-reboot")
UNIT = "gway-remote-rust-pilot.service"
CONFIG = Path("/etc/gway-remote-rust-pilot/broker.json")
STATE = ROOT / "phase.json"
HELPER = "/usr/local/libexec/pilot-ledger-rollback.py"


def run(*args, check=True):
    return subprocess.run(args, check=check)


def sync(path, directory=False):
    fd = os.open(path, os.O_RDONLY | (os.O_DIRECTORY if directory else 0))
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def ledger(path, version, receipt):
    with sqlite3.connect(path) as db:
        db.execute(f"PRAGMA user_version={version}")
        db.execute("CREATE TABLE synthetic_receipt(value TEXT NOT NULL)")
        db.execute("INSERT INTO synthetic_receipt VALUES (?)", (receipt,))
    path.chmod(0o600)


def save_and_reboot(state, boot):
    state["boots"].append(boot)
    STATE.write_text(json.dumps(state))
    sync(STATE)
    sync(ROOT, directory=True)
    run("systemctl", "reboot", "--no-block")


def main():
    assert os.geteuid() == 0
    run("systemctl", "is-active", "--quiet", "gway-python-fixture.service")
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    if not STATE.exists():
        ledger(ROOT / "ledger.sqlite", 13, "profile-receipt")
        ledger(ROOT / "legacy-fixture.sqlite", 11, "legacy-receipt")
        run("systemctl", "start", UNIT)
        run("systemctl", "enable", UNIT)
        run("systemctl", "stop", UNIT)
        legacy_config = b'{"enable_profiles":false}'
        state = {
            "legacy": digest(ROOT / "legacy-fixture.sqlite"),
            "profile": digest(ROOT / "ledger.sqlite"),
            "baseline": hashlib.sha256(legacy_config).hexdigest(),
            "unit": digest(Path("/etc/systemd/system") / UNIT),
            "boots": [],
        }
        helper = [sys.executable, HELPER, str(ROOT), state["legacy"], state["profile"]]
        run(*helper, "--arm", state["baseline"])
        run("systemctl", "daemon-reload")
        assert run(*helper, "--fault", "archive", check=False).returncode == 73
        assert not (ROOT / "ledger.sqlite").exists()
        save_and_reboot(state, boot)
        return

    state = json.loads(STATE.read_text())
    assert digest(Path("/etc/systemd/system") / UNIT) == state["unit"]
    assert boot not in state["boots"], "expected a new kernel boot"
    assert (ROOT / "rust-starts").read_text().splitlines() == ["profile-receipt"]
    assert run("systemctl", "start", UNIT, check=False).returncode != 0
    helper = [sys.executable, HELPER, str(ROOT), state["legacy"], state["profile"]]
    if len(state["boots"]) == 1:
        assert run(*helper, "--fault", "restore", check=False).returncode == 74
        assert digest(ROOT / "ledger.sqlite") == state["legacy"]
        save_and_reboot(state, boot)
        return

    assert len(state["boots"]) == 2
    run(*helper)
    CONFIG.write_bytes(b'{"enable_profiles":false}')
    sync(CONFIG)
    sync(CONFIG.parent, directory=True)
    run(*helper, "--release")
    run("systemctl", "daemon-reload")
    run("systemctl", "start", UNIT)
    run("systemctl", "is-active", "--quiet", "gway-python-fixture.service")
    assert (ROOT / "rust-starts").read_text().splitlines() == ["profile-receipt", "legacy-receipt"]
    assert digest(ROOT / "profile-fixture.sqlite") == state["profile"]
    assert digest(ROOT / "ledger.sqlite") == state["legacy"]
    assert digest(Path("/etc/systemd/system") / UNIT) == state["unit"]
    with open("/dev/ttyS0", "w") as console:
        console.write("GWAY_REBOOT_RECOVERY_OK: two fresh boots, official unit unchanged, persistent gate and both receipts\n")
    run("systemctl", "poweroff", "--no-block")


if __name__ == "__main__":
    main()
