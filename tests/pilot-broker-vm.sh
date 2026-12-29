#!/usr/bin/env bash
# Install the pilot in a disposable hosted CI VM for an actual SSH round trip.
set -euo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
binary=${1:?path to built pilot broker}
unit=gway-remote-rust-pilot
unit_source=${2:-packaging/linux/$unit.service}
sshd_template=${3:-packaging/linux/sshd_config.example}
rust_client_test=${4:-}
openssh_client=${5:-}
listen_address=127.0.0.1
if [ -n "$rust_client_test" ]; then
    test -x "$openssh_client"
    listen_address=10.254.99.7
fi
ssh_user=gway-rust-pilot-ssh
workload_user=gway-rust-pilot-work
config=/etc/$unit
state=/var/lib/$unit
runtime=/run/$unit
installed=/usr/libexec/$unit
unitfile=/etc/systemd/system/$unit.service
dropin=/run/systemd/system/$unit.service.d
hold_dropin=/etc/systemd/system/$unit.service.d
for path in "$config" "$state" "$runtime" "$installed" "$unitfile" "$dropin" "$hold_dropin"; do
    test ! -e "$path" && test ! -L "$path"
done
for user in "$ssh_user" "$workload_user"; do
    ! getent passwd "$user"
    ! getent group "$user"
done

scratch=$(mktemp -d)
sshd_pid=
loopback_added=no
cleanup() {
    if [ -n "$sshd_pid" ]; then
        kill "$sshd_pid" 2>/dev/null || true
        wait "$sshd_pid" 2>/dev/null || true
    fi
    systemctl stop "$unit" || true
    if [ "$loopback_added" = yes ]; then
        ip address del "$listen_address/32" dev lo
    fi
    if [ "${succeeded:-}" != yes ]; then
        journalctl -u "$unit" --no-pager -n 30 || true
        cat "$scratch/sshd.log" 2>/dev/null || true
        if [ -f "$state/ledger.sqlite" ]; then
            python3 - "$state/ledger.sqlite" <<'PYLOG' || true
import sqlite3
import sys
with sqlite3.connect("file:" + sys.argv[1] + "?mode=ro", uri=True) as db:
    print("Synthetic request states:", db.execute("SELECT request_id,state,worker_evidence,legacy_exit_code FROM request_current").fetchall())
    print("Native evidence types:", db.execute("SELECT request_id,identity_json IS NOT NULL,exit_code,signal,stop_request FROM linux_process_evidence").fetchall())
PYLOG
        fi
    fi
    rm -f -- "$installed" "$unitfile"
    rm -rf -- "$config" "$state" "$scratch" "$dropin" "$hold_dropin"
    systemctl daemon-reload
    userdel "$ssh_user" || true
    userdel "$workload_user" || true
}
trap cleanup EXIT
useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /bin/sh "$ssh_user"
useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$workload_user"
# Ubuntu's OpenSSH requires an unlocked account for public-key auth.
# Password authentication stays disabled in the dedicated listener.
passwd -d "$ssh_user"
install -d -m 0755 "$config"
install -d -m 0755 /run/sshd
install -Dm0755 "$binary" "$installed"
install -Dm0644 "$unit_source" "$unitfile"
ssh-keygen -q -t ed25519 -N '' -f "$scratch/client"
ssh-keygen -q -t ed25519 -N '' -f "$config/ssh_host_ed25519_key"
install -m 0644 "$scratch/client.pub" "$config/authorized_keys"
if [ "$listen_address" != 127.0.0.1 ]; then
    ip address add "$listen_address/32" dev lo
    loopback_added=yes
fi
port=$(python3 - "$listen_address" <<'PY'
import socket
import sys
with socket.socket() as sock:
    sock.bind((sys.argv[1], 0))
    print(sock.getsockname()[1])
PY
)
sed -e "s/@PILOT_PORT@/$port/" -e "s/@PILOT_LISTEN_ADDRESS@/$listen_address/" \
    "$sshd_template" > "$scratch/sshd_config"
printf 'UsePAM no\n' >> "$scratch/sshd_config"
printf '[%s]:%s %s\n' "$listen_address" "$port" "$(cat "$config/ssh_host_ed25519_key.pub")" > "$scratch/known_hosts"
python3 - "$config" "$ssh_user" "$workload_user" "$scratch" "$listen_address" "$port" <<'PY'
import base64
import hashlib
import json
import os
import pathlib
import pwd
import sys

directory = pathlib.Path(sys.argv[1])
ssh, workload = (pwd.getpwnam(name) for name in sys.argv[2:4])
scratch = pathlib.Path(sys.argv[4])
host = (directory / "ssh_host_ed25519_key.pub").read_text().split()[1]
config = dict(node="gway-987654321", address="10.254.99.7",
              host_key_sha256=hashlib.sha256(base64.b64decode(host)).hexdigest(),
              principal="000000000000000000000001",
              ssh_uid=ssh.pw_uid, ssh_gid=ssh.pw_gid,
              workload_uid=workload.pw_uid, workload_gid=workload.pw_gid)
os.umask(0o077)
with (directory / "broker.json").open("x") as stream:
    json.dump(config, stream)
(scratch / "client-fixture.json").write_text(json.dumps(dict(
    node=config["node"], address=sys.argv[5], host_key_sha256=config["host_key_sha256"],
    port=int(sys.argv[6]), login=ssh.pw_name
)))
(scratch / "pilot-hosts").write_text(f'{config["node"]} ssh-ed25519 {host}\n')
PY
install -d -m 0755 "$dropin"
printf '[Service]\nExecStartPre=/usr/bin/grep ^Cap /proc/self/status\nExecStartPre=/bin/cat /proc/self/uid_map /proc/self/gid_map\nExecStartPre=/usr/bin/setpriv --reuid %s --regid %s --clear-groups --no-new-privs --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- /bin/true\n' \
    "$(id -u "$workload_user")" "$(id -g "$workload_user")" > "$dropin/verify-privilege-drop.conf"
systemd-analyze verify "$unitfile"
systemctl daemon-reload
systemctl start "$unit"
for _ in {1..100}; do
    test -S "$runtime/requests.sock" && break
    sleep .05
done
test -S "$runtime/requests.sock"
/usr/sbin/sshd -t -f "$scratch/sshd_config"
/usr/sbin/sshd -D -e -f "$scratch/sshd_config" 2>"$scratch/sshd.log" &
sshd_pid=$!
python3 - "$scratch" "$unit" "$ssh_user" "$workload_user" "$port" "$listen_address" "${GWAY_CI_REAL_PROFILE_SECONDS:-}" <<'PY'
import json
from pathlib import Path
import socket
import subprocess
import sys
import time

scratch, unit, login, workload, port, address = sys.argv[1:7]
node = "gway-987654321"
remote = ["ssh", "-F", "/dev/null", "-T", "-oBatchMode=yes", "-oIdentitiesOnly=yes",
          "-oStrictHostKeyChecking=yes", f"-oUserKnownHostsFile={scratch}/known_hosts",
          "-i", f"{scratch}/client", "-p", port, f"{login}@{address}",
          "echo forced-command-must-ignore-this"]

def wire(operation, key, **fields):
    return json.dumps(dict(operation=operation, node=node, request_id=key) | fields).encode()

def call(operation, key, expect_error=False, **fields):
    reply = subprocess.run(remote, input=wire(operation, key, **fields), capture_output=True, timeout=10)
    if expect_error:
        assert reply.returncode != 0 and not reply.stdout, reply
        return
    assert not reply.returncode, (operation, reply.returncode, reply.stderr.decode(errors="replace"))
    result = json.loads(reply.stdout)
    assert (result["node"], result["request_id"]) == (node, key), result
    return result

def wait_for(predicate):
    deadline = time.monotonic() + 5
    while not (result := predicate()):
        assert time.monotonic() < deadline, "pilot did not reach expected state"
        time.sleep(.025)
    return result

def online():
    try:
        with socket.create_connection((address, int(port)), timeout=.2):
            return True
    except OSError:
        return False

wait_for(online)
ok = "1" * 32
failure = subprocess.run(
    ["runuser", "-u", workload, "-g", login, "--", f"/usr/libexec/{unit}", "relay"],
    input=wire("submit", ok, command="exit 19"), capture_output=True, timeout=8)
assert failure.returncode and not failure.stdout, failure
bad = "2" * 32
call("submit", bad, expect_error=True, command="exit 19", node="gway-987654322")
command = "echo synthetic-private-output; exit 7"
assert call("submit", ok, command=command)["status"] == "accepted"
assert call("submit", ok, command=command)["status"] == "accepted"
call("submit", ok, expect_error=True, command="exit 19")

def terminal(key, state):
    result = call("result", key, cursor=0)
    return result if result["status"] == state else None

result = wait_for(lambda: terminal(ok, "failed"))
assert (result["exit_code"], result["stdout"], result["stderr"]) == (7, "", ""), result
active = "3" * 32
assert call("submit", active, command="/bin/sleep 30 & wait")["status"] == "accepted"
group = Path(f"/sys/fs/cgroup/system.slice/{unit}.service/gway-{active}")
wait_for(lambda: len((group / "cgroup.procs").read_text().splitlines()) > 1)
assert call("cancel", active)["status"] == "cancel_requested"
wait_for(lambda: terminal(active, "cancelled"))
assert "populated 0" in (group / "cgroup.events").read_text()

subprocess.run(["systemctl", "stop", unit], check=True)
assert online()
call("submit", "4" * 32, expect_error=True, command="exit 19")
subprocess.run(["systemctl", "start", unit], check=True)
wait_for(lambda: Path(f"/run/{unit}/requests.sock").exists())
assert call("result", ok, cursor=0) == result
assert call("submit", ok, command=command)["status"] == "accepted"
# Only the disposable service opts into capture. Exercise the same socket
# peer UID and SSH path as above, with bounded durable cursor pages.
broker_config = Path(f"/etc/{unit}/broker.json")
def capture_enabled(enabled):
    subprocess.run(["systemctl", "stop", unit], check=True)
    details = json.loads(broker_config.read_text())
    details["retain_output"] = enabled
    broker_config.write_text(json.dumps(details))
    subprocess.run(["systemctl", "start", unit], check=True)
    wait_for(lambda: Path(f"/run/{unit}/requests.sock").exists())

capture_enabled(True)
captured = "5" * 32
payload = r"head -c 26000 /dev/zero | tr '\000' x; head -c 26000 /dev/zero | tr '\000' y >&2; exit 7"
assert call("submit", captured, command=payload)["status"] == "accepted"
first = wait_for(lambda: terminal(captured, "failed"))
assert first["exit_code"] == 7 and first["cursor"] is not None and first["truncated"]
assert call("result", captured, cursor=0) == first
def all_output():
    page = first
    cursor = 0
    stdout, stderr = [], []
    for _ in range(16):
        stdout.append(page["stdout"])
        stderr.append(page["stderr"])
        assert page["truncated"] and page["exit_code"] == 7
        assert len(page["stdout"]) + len(page["stderr"]) <= 4096
        next_cursor = page["cursor"]
        if next_cursor is None:
            return "".join(stdout), "".join(stderr)
        # Node receipts serialize the offset as text. Result requests
        # carry the same internal offset as an unsigned JSON number.
        assert isinstance(next_cursor, str) and next_cursor.isascii() and next_cursor.isdecimal()
        offset = int(next_cursor)
        assert str(offset) == next_cursor and offset > cursor
        cursor = offset
        page = call("result", captured, cursor=cursor)
    raise AssertionError("cursor did not terminate")

expected = ("x" * (24 * 1024), "y" * (24 * 1024))
assert all_output() == expected
capture_enabled(False)
assert call("result", captured, cursor=0) == first
assert all_output() == expected
print("retained private stdout/stderr: bounds, truncation, cursor replay and restart passed")
print("systemd broker and pinned OpenSSH: peer UID, binding, receipt, cancellation, restart and isolated stop passed")
legacy_receipt = call("result", ok, cursor=0)

# Use a separate fresh ledger only inside this disposable CI service.
# Stop the legacy fixture before moving its private ledger aside.
import hashlib
import sqlite3
baseline_config = broker_config.read_bytes()
baseline_config_hash = hashlib.sha256(baseline_config).hexdigest()
ledger_path = Path(f"/var/lib/{unit}/ledger.sqlite")
dropin = Path(f"/run/systemd/system/{unit}.service.d/profile-fixture.conf")
def profile_parent(memory):
    dropin.write_text(f"[Service]\nDelegateSubgroup=broker\nMemoryMax={memory}\nMemorySwapMax=0\n")
    subprocess.run(["systemctl", "daemon-reload"], check=True)
    subprocess.run(["systemctl", "start", unit], check=True)
    wait_for(lambda: Path(f"/run/{unit}/requests.sock").exists())

subprocess.run(["systemctl", "stop", unit], check=True)
ledger_path.rename(ledger_path.with_name("legacy-fixture.sqlite"))
settings = json.loads(broker_config.read_text())
settings.update(retain_output=True, enable_profiles=True, profile_policy="laboratory_v2_v3")
broker_config.write_text(json.dumps(settings))
profile_parent("256M")
standard3 = dict(profile_version=3, runtime_seconds=300, memory_max_bytes=536870912)
denied = call("submit_profile", "6" * 32, profile="standard", command="exit 91", **standard3)
assert (denied["status"], denied["reason"]) == ("rejected", "capacity_or_admission"), denied
subprocess.run(["systemctl", "stop", unit], check=True)
profile_parent("2G")

def poll_profile(identifier, binding, terminal_state):
    def poll():
        result = call("result_profile", identifier, cursor=0, **binding)
        return result if result["status"] == terminal_state else None
    return wait_for(poll)

for digit, name, binding in (
    ("7", "standard", dict(profile_version=2,runtime_seconds=300)),
    ("8", "extended", dict(profile_version=2,runtime_seconds=900)),
    ("9", "standard", standard3),
    ("b", "extended", dict(profile_version=3,runtime_seconds=900,memory_max_bytes=1073741824)),
):
    identifier = digit * 32
    payload = "printf profile-out; printf profile-err >&2; exit 7"
    assert call("submit_profile", identifier, profile=name, command=payload, **binding)["status"] == "accepted"
    result = poll_profile(identifier, binding, "failed")
    assert (result["stdout"], result["stderr"], result["exit_code"]) == ("profile-out", "", 7), result
    assert result["cursor"] == str(len("profile-out")), result
    second_page = call("result_profile", identifier, cursor=int(result["cursor"]), **binding)
    assert (second_page["stdout"], second_page["stderr"], second_page["exit_code"], second_page["cursor"]) == ("", "profile-err", 7, None), second_page
    assert all(result[k] == v for k, v in binding.items())
    assert call("submit_profile", identifier, profile=name, command=payload, **binding)["status"] == "accepted"
    call("submit_profile", identifier, profile=name, command="exit 8", expect_error=True, **binding)

binding = dict(profile_version=2,runtime_seconds=300)
task_pressure = """import subprocess
children = []
try:
    for _ in range(32):
        children.append(subprocess.Popen(['/bin/sleep', '10']))
except BlockingIOError:
    pass
else:
    raise AssertionError('missing task limit')
finally:
    for child in children:
        child.terminate()
    for child in children:
        child.wait()
raise SystemExit(7)
"""
for digit, script, code in (
    ("c", "data = bytearray(160 * 1024 * 1024)\nfor i in range(0,len(data),4096): data[i] = 1", None),
    ("d", task_pressure, 7),
):
    import shlex
    identifier = digit * 32
    assert call("submit_profile", identifier, profile="standard",
                command="exec /usr/bin/python3 -I -c " + shlex.quote(script), **binding)["status"] == "accepted"
    result = poll_profile(identifier, binding, "failed")
    assert result["exit_code"] == code

active, blocked = "e" * 32, "f" * 32
assert call("submit_profile", active, profile="standard", command="exec /bin/sleep 20", **binding)["status"] == "accepted"
assert call("submit_profile", blocked, profile="standard", command="exit 91", **binding)["reason"] == "capacity_or_admission"
def profile_sleep_started():
    group = Path(f"/sys/fs/cgroup/system.slice/{unit}.service/gway-{active}")
    for pid in (group / "cgroup.procs").read_text().splitlines():
        try:
            if (Path("/proc") / pid / "comm").read_text().strip() == "sleep":
                return True
        except FileNotFoundError:
            pass
    return False
wait_for(profile_sleep_started)
assert call("cancel_profile", active, **binding)["status"] == "cancel_requested"
poll_profile(active, binding, "cancelled")
subprocess.run(["systemctl", "restart", unit], check=True)
wait_for(lambda: Path(f"/run/{unit}/requests.sock").exists())
assert poll_profile("9" * 32, standard3, "failed")["stdout"] == "profile-out"
with sqlite3.connect(ledger_path.as_uri() + "?mode=ro", uri=True) as db:
    assert db.execute("PRAGMA user_version").fetchone()[0] == 13
    for digit, want_oom, want_tasks, code in (("c", True, False, None), ("d", False, True, 7)):
        oom, tasks, recorded = db.execute(
            "SELECT oom_kills,task_limit_hits,exit_code FROM linux_resource_evidence JOIN linux_process_evidence USING(request_id,event_no) WHERE request_id=?",
            (digit * 32,),
        ).fetchone()
        assert (oom > 0, tasks > 0, recorded) == (want_oom, want_tasks, code)
    for identifier, seconds in (("7" * 32, 300), ("b" * 32, 900)):
        assert db.execute("SELECT expires_at-created_at FROM request_current WHERE request_id=?", (identifier,)).fetchone()[0] == seconds * 1_000_000
print("profile broker: v2/v3 SSH receipts, budgets, restart, pressure, cancellation and single-job admission passed")

# The regular CI remains short. The dedicated hosted workflow opts into
# one whole profile lease per disposable VM.
real_seconds = sys.argv[7]
if real_seconds:
    assert real_seconds in {"300", "900"}
    seconds = int(real_seconds)
    name = "standard" if seconds == 300 else "extended"
    binding = dict(profile_version=2, runtime_seconds=seconds)
    expected_memory = 134217728
    if seconds == 900:
        expected_memory = 1073741824
        binding.update(profile_version=3, memory_max_bytes=expected_memory)
    identifier = "ab" * 16
    service_group = Path(f"/sys/fs/cgroup/system.slice/{unit}.service")
    assert (service_group / "memory.max").read_text().strip() == str(2 * 1024**3)
    assert (service_group / "memory.swap.max").read_text().strip() == "0"
    assert not (service_group / "cgroup.procs").read_text().strip()
    assert (service_group / "broker" / "cgroup.procs").read_text().strip()
    assert {"memory", "pids"} <= set((service_group / "cgroup.subtree_control").read_text().split())
    start = time.monotonic()
    accepted = call("submit_profile", identifier, profile=name,
                    command=f"printf deadline-marker; exec /bin/sleep {seconds + 120}", **binding)
    assert accepted["status"] == "accepted"
    group = service_group / f"gway-{identifier}"
    assert (group / "memory.max").read_text().strip() == str(expected_memory)
    assert (group / "pids.max").read_text().strip() == "32"
    while True:
        observation = call("result_profile", identifier, cursor=0, **binding)
        elapsed = time.monotonic() - start
        assert elapsed < seconds + 45, (elapsed, observation["status"])
        if observation["status"] == "timed_out":
            assert elapsed >= seconds, elapsed
            assert observation["exit_code"] is None and observation["stdout"] == "deadline-marker"
            break
        assert observation["status"] in {"queued", "running"}, observation
        time.sleep(2)
    assert "populated 0" in (group / "cgroup.events").read_text().splitlines()

    def deadline_receipt(database):
        with sqlite3.connect(database.as_uri() + "?mode=ro", uri=True) as db:
            assert db.execute("PRAGMA user_version").fetchone()[0] == 13
            event = db.execute(
                "SELECT c.state,c.expires_at-c.created_at,c.updated_at-c.created_at,"
                "e.exit_code,e.signal,e.stop_request,r.oom_kills,r.task_limit_hits "
                "FROM request_current c JOIN linux_resource_evidence r ON r.request_id=c.request_id "
                "JOIN linux_process_evidence e "
                "ON e.request_id=r.request_id AND e.event_no=r.event_no WHERE c.request_id=?",
                (identifier,),
            ).fetchone()
        assert event is not None
        state, lease, duration, code, signal, stop, oom, tasks = event
        assert state == "timed_out" and lease == seconds * 1000000, event
        assert duration >= lease - 500000 and duration < (seconds + 45) * 1000000, event
        assert (code, signal, stop, oom, tasks) == (None, 9, "deadline", 0, 0), event
        return event

    deadline_before_rollback = deadline_receipt(ledger_path)
    print(f"real profile deadline: v{binding['profile_version']} {seconds}s, elapsed={elapsed:.2f}s", flush=True)

# Narrow admission without changing ownership of already recorded receipts.
subprocess.run(["systemctl", "stop", unit], check=True)
settings["profile_policy"] = "canary_v2_standard"
broker_config.write_text(json.dumps(settings))
profile_parent("2G")
v2_standard = dict(profile_version=2, runtime_seconds=300)
v2_extended = dict(profile_version=2, runtime_seconds=900)
v3_extended = dict(profile_version=3, runtime_seconds=900, memory_max_bytes=1073741824)
canary_denials = (
    ("ba" * 16, "extended", v2_extended),
    ("be" * 16, "standard", standard3),
    ("bc" * 16, "extended", v3_extended),
)
for identifier, name, binding in canary_denials:
    for _ in range(2):
        refusal = call("submit_profile", identifier, profile=name, command="exit 91", **binding)
        assert (refusal["status"], refusal["reason"]) == ("rejected", "capacity_or_admission"), refusal
    assert not Path(f"/sys/fs/cgroup/system.slice/{unit}.service/gway-{identifier}").exists()

old_v3 = poll_profile("9" * 32, standard3, "failed")
assert old_v3["profile_version"] == 3 and old_v3["runtime_seconds"] == 300
identifier = "bd" * 16
assert call("submit_profile", identifier, profile="standard",
            command="printf canary-v2; exec /bin/sleep 20", **v2_standard)["status"] == "accepted"
group = Path(f"/sys/fs/cgroup/system.slice/{unit}.service/gway-{identifier}")
def canary_started():
    for pid in (group / "cgroup.procs").read_text().splitlines():
        try:
            if (Path("/proc") / pid / "comm").read_text().strip() == "sleep":
                return True
        except FileNotFoundError:
            pass
    return False
wait_for(canary_started)
assert (group / "memory.max").read_text().strip() == "134217728"
assert (group / "pids.max").read_text().strip() == "32"
assert call("cancel_profile", identifier, **v2_standard)["status"] == "cancel_requested"
terminal = poll_profile(identifier, v2_standard, "cancelled")
assert terminal["stdout"] == "canary-v2" and terminal["exit_code"] is None
with sqlite3.connect(ledger_path.as_uri() + "?mode=ro", uri=True) as db:
    assert db.execute("SELECT expires_at-created_at FROM request_current WHERE request_id=?",
                      (identifier,)).fetchone() == (300 * 1_000_000,)
print("canary allowlist: v2 Standard 128 MiB/300s/32 tasks, other profiles refused, prior receipts preserved")

# Restore the original fixture before the existing Rust-client compatibility check.
subprocess.run(["systemctl", "stop", unit], check=True)
# Keep the launcher closed through both durable file changes. Interrupt
# distinct helper processes after each fsync and resume with the same hashes.
def ledger_digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()
legacy_digest = ledger_digest(ledger_path.with_name("legacy-fixture.sqlite"))
profile_digest = ledger_digest(ledger_path)
recovery = ["python3", "tests/pilot-ledger-rollback.py", str(ledger_path.parent),
            legacy_digest, profile_digest]
subprocess.run(recovery + ["--arm", baseline_config_hash], check=True)
subprocess.run(["systemctl", "daemon-reload"], check=True)
for fault, code in (("archive", 73), ("restore", 74)):
    assert subprocess.run(recovery + ["--fault", fault]).returncode == code
    assert subprocess.run(["systemctl", "start", unit], capture_output=True).returncode != 0
subprocess.run(recovery, check=True)
assert ledger_digest(ledger_path) == legacy_digest
assert ledger_digest(ledger_path.with_name("profile-fixture.sqlite")) == profile_digest
print("interrupted rollback: both ledgers verified, broker withheld until recovery passed")
broker_config.write_bytes(baseline_config)
with broker_config.open("rb") as stream:
    import os
    os.fsync(stream.fileno())
dropin.unlink()
subprocess.run(["systemctl", "daemon-reload"], check=True)
subprocess.run(recovery + ["--release"], check=True)
subprocess.run(["systemctl", "daemon-reload"], check=True)
subprocess.run(["systemctl", "start", unit], check=True)
wait_for(lambda: Path(f"/run/{unit}/requests.sock").exists())

if real_seconds:
    assert call("result", ok, cursor=0) == legacy_receipt
    assert deadline_receipt(ledger_path.with_name("profile-fixture.sqlite")) == deadline_before_rollback
    print("rollback: legacy service receipt and archived schema-13 deadline receipt preserved", flush=True)

PY
if [ -n "$rust_client_test" ]; then
    # The pinned client replaces the executable only inside the test's
    # private mount namespace. The runner and listener keep their binaries.
    unshare --mount --propagation private bash -eu -c '
        mount --bind "$1" /usr/bin/ssh
        env GWAY_TEST_PILOT_CLIENT="$2" "$3" --exact openssh::real_pilot_client_submits_and_reconciles_over_dedicated_port --nocapture
    ' pilot-client "$openssh_client" "$scratch" "$rust_client_test"
fi
succeeded=yes
