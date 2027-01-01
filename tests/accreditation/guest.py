"""Disposable, disconnected Ubuntu guest. All identities and data are synthetic."""
import fcntl
import hashlib
import json
import os
from contextlib import closing
from pathlib import Path
import sqlite3
import subprocess
import uuid


ROOT = Path("/var/lib/gway-accreditation")
CLI = ROOT / "owner/gway-remote"
STATE = ROOT / "attempt.json"
UNITS = ("gway-accreditation-observer.service", "gway-accreditation-observer.timer")
SYSTEM = Path("/etc/systemd/system")
VENDOR = Path("/usr/lib/systemd/system")
STAMP = ROOT / "observer-starts"
SLOTS = ("restore", "retain")


def require(ok, code):
    if not ok:
        raise ValueError(code)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def refresh(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def durable(path, data):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as out:
        out.write(data)
        out.flush()
        os.fsync(out.fileno())
    refresh(path.parent)


def save_attempt(state, stage):
    state["stage"] = stage
    temp = ROOT / "next.json"
    durable(temp, json.dumps(state, sort_keys=True).encode())
    temp.replace(STATE)
    refresh(ROOT)


def run(*args, **kw):
    return subprocess.run(args, check=True, timeout=45, **kw)


def control(*args):
    return run("systemctl", *args)


def off(unit):
    return subprocess.run(["systemctl", "is-active", "--quiet", unit], timeout=10).returncode != 0


def current_boot():
    return Path("/proc/sys/kernel/random/boot_id").read_text().strip()


def identity():
    return {
        "machine": Path("/etc/machine-id").read_text().strip(),
        "cli": digest(CLI),
        "archive": digest(ROOT / "owner-a.tar.gz"),
        "release": (ROOT / "owner/commit").read_text().strip(),
        "units": {unit: digest(VENDOR / unit) for unit in UNITS},
    }


def checked_files():
    for manifest in ("owner-a.sha256", "seed.sha256"):
        run("sha256sum", "-c", manifest, cwd=ROOT)
    run("sha256sum", "-c", ROOT / "cli.sha256", cwd=CLI.parent)


def ledger(slot):
    return ROOT / slot / "legacy/ledger.sqlite"


def cold(path):
    require(path.is_file() and not path.is_symlink(), "store")
    require(not any(os.path.lexists(str(path) + suffix) for suffix in ("-wal", "-shm", "-journal")),
            "not_standalone")


def inspect(path, schema):
    cold(path)
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        require(db.execute("PRAGMA user_version").fetchone() == (schema,), "schema")
        require(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "integrity")
        require(db.execute("PRAGMA foreign_key_check").fetchall() == [], "foreign_keys")
        return tuple(
            db.execute("SELECT * FROM " + table + " ORDER BY 1,2").fetchall()
            for table in ("ledger_identity", "requests", "request_events", "linux_private_output")
        )


def observer():
    rows = inspect(ledger("restore"), 11)
    require(len(rows[1]) == 1 and len(rows[2]) == 2 and len(rows[3]) == 1, "observer_receipt")
    with STAMP.open("a", encoding="utf-8") as out:
        out.write(current_boot() + "\n")
        out.flush()
        os.fsync(out.fileno())


def checked_fence(state, attempt):
    require(attempt == state["attempt"], "stale_attempt")
    require(identity() == state["identity"], "identity")
    for unit in UNITS:
        require((SYSTEM / unit).readlink() == Path("/dev/null") and off(unit), "fence")
    require(STAMP.read_text().splitlines() == [state["boot1"]], "observer_reentered")


def refused(code, operation):
    try:
        operation()
    except ValueError as error:
        require(str(error) == code, "unexpected_refusal")
    else:
        raise RuntimeError("missing_refusal")


def begin():
    require(not STATE.exists(), "attempt_exists")
    for slot in SLOTS:
        folder = ROOT / slot
        folder.mkdir(mode=0o700)
        run(ROOT / "seed", "--ignored", "--exact", "seed_ansibler_ledger", cwd=folder)
    control("enable", *UNITS)
    control("start", *UNITS)
    require(all(not off(unit) for unit in UNITS), "observer_not_active")
    control("stop", UNITS[1], UNITS[0])
    control("mask", *UNITS)
    refresh(SYSTEM)
    state = {"attempt": uuid.uuid4().hex, "identity": identity(), "boot1": current_boot(), "stores": {}}
    checked_fence(state, state["attempt"])
    for slot in SLOTS:
        path = ledger(slot)
        original = inspect(path, 11)
        backup = path.parent / "source.sqlite"
        durable(backup, path.read_bytes())
        require(inspect(backup, 11) == original, "backup_rows")
        state["stores"][slot] = {
            "source_sha256": digest(backup), "ledger_id": original[0][0][1],
        }
    save_attempt(state, "fenced")
    for slot in SLOTS:
        path = ledger(slot)
        source = state["stores"][slot]
        original = inspect(path, 11)
        receipt = run(
            CLI, "provider", "upgrade", "--ledger", path, "--backup", path.parent / "source.sqlite",
            "--source-schema", "11", "--ledger-id", source["ledger_id"],
            "--backup-sha256", source["source_sha256"], "-j", stdout=subprocess.PIPE,
        )
        require(json.loads(receipt.stdout) == {"status":"catalog_current","schema":14,"changed":True},
                "upgrade_receipt")
        require(inspect(path, 14) == original, "upgrade_rows")
        refresh(path)
        source["target_sha256"] = digest(path)
    save_attempt(state, "upgraded")


def restore(state, attempt, slot):
    checked_fence(state, attempt)
    require(state["stage"] == "upgraded", "wrong_phase")
    path = ledger(slot)
    source = state["stores"][slot]
    backup = path.parent / "source.sqlite"
    lock = path.parent / ".remote-ledger-writer.lock"
    fd = os.open(lock, os.O_RDWR | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        cold(path)
        require(digest(path) == source["target_sha256"], "newer_or_changed")
        rows = inspect(path, 14)
        require(digest(backup) == source["source_sha256"] and inspect(backup, 11) == rows
                and rows[0][0][1] == source["ledger_id"], "source_mismatch")
        durable(path.parent / "retired.sqlite", path.read_bytes())
        staged = path.parent / "restoring.sqlite"
        durable(staged, backup.read_bytes())
        require(digest(staged) == source["source_sha256"], "staged_mismatch")
        staged.replace(path)
        refresh(path.parent)
        require(inspect(path, 11) == rows, "restored_rows")
    finally:
        os.close(fd)


def append_synthetic_receipt(path):
    prefix = "1123456789abcdef0123456789abcdef"
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("PRAGMA foreign_keys=ON")
        db.execute(
            "INSERT INTO requests SELECT ?1,principal,node,host_key,kind,payload_digest,"
            "created_at,expires_at,profile_id,become_requested,context_requested FROM requests",
            (prefix,),
        )
        db.execute(
            "INSERT INTO request_payloads SELECT ?1,payload,context_json FROM request_payloads",
            (prefix,),
        )
        db.execute(
            "INSERT INTO request_events SELECT ?1,event_no,state,worker_evidence,cancel_requested,"
            "observed_at,origin,legacy_exit_code FROM request_events",
            (prefix,),
        )


def recover():
    state = json.loads(STATE.read_bytes())
    require(state["stage"] == "upgraded" and current_boot() != state["boot1"], "reboot")
    checked_fence(state, state["attempt"])
    for unit in UNITS:
        denied = subprocess.run(["systemctl", "start", unit], timeout=15, capture_output=True)
        require(denied.returncode != 0, "masked_start_succeeded")
    checked_fence(state, state["attempt"])
    before = digest(ledger("restore"))
    refused("stale_attempt", lambda: restore(state, "other-attempt", "restore"))
    require(digest(ledger("restore")) == before, "stale_write")
    path = ledger("retain")
    append_synthetic_receipt(path)
    changed = digest(path)
    require(len(inspect(path, 14)[1]) == 2, "later_receipt")
    refused("newer_or_changed", lambda: restore(state, state["attempt"], "retain"))
    require(digest(path) == changed, "lost_receipt")
    restore(state, state["attempt"], "restore")
    state["boot2"] = current_boot()
    state["retained_sha256"] = changed
    save_attempt(state, "restored")


def verify():
    state = json.loads(STATE.read_bytes())
    require(state["stage"] == "restored" and current_boot() not in (state["boot1"], state["boot2"]),
            "second_reboot")
    checked_fence(state, state["attempt"])
    source = state["stores"]["restore"]
    path = ledger("restore")
    require(digest(path) == source["source_sha256"] and digest(path.parent / "retired.sqlite")
            == source["target_sha256"], "restored_provenance")
    require(inspect(path, 11) == inspect(path.parent / "source.sqlite", 11), "restored_semantics")
    require(digest(ledger("retain")) == state["retained_sha256"]
            and len(inspect(ledger("retain"), 14)[1]) == 2, "retained_semantics")
    # Release only the disposable observer after checking all evidence.
    control("unmask", *UNITS)
    control("start", UNITS[0])
    require(STAMP.read_text().splitlines() == [state["boot1"], current_boot()], "readback")
    print("package sha256", state["identity"]["archive"], "commit", state["identity"]["release"], flush=True)


def main():
    import sys

    require(os.geteuid() == 0 and "gway.fixture=ledger-accreditation" in
            Path("/proc/cmdline").read_text().split(), "disposable_guest_only")
    if sys.argv[1:] == ["observe"]:
        observer()
        return
    require(sys.argv[1:] == ["run"], "fixture_entrypoint")
    checked_files()
    unrelated = run("systemctl", "show", "gway-accreditation-unrelated.service", "-p", "MainPID",
                    "--value", stdout=subprocess.PIPE).stdout
    require(int(unrelated) > 0, "unrelated_not_running")
    phase = json.loads(STATE.read_bytes())["stage"] if STATE.exists() else None
    action, number = {None: (begin, 1), "upgraded": (recover, 2), "restored": (verify, 3)}[phase]
    action()
    require(unrelated == run("systemctl", "show", "gway-accreditation-unrelated.service",
                             "-p", "MainPID", "--value", stdout=subprocess.PIPE).stdout,
            "unrelated_changed")
    print(f"GWAY_ACCREDITATION_BOOT_{number}", flush=True)
    os.sync()
    control("poweroff" if number == 3 else "reboot", "--no-block")


if __name__ == "__main__":
    main()
