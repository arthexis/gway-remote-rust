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
unitfile=/usr/lib/systemd/system/$unit.service
dropin=/run/systemd/system/$unit.service.d
for path in "$config" "$state" "$runtime" "$installed" "$unitfile" "$dropin"; do
    test ! -e "$path"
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
    rm -rf -- "$config" "$state" "$scratch" "$dropin"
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
python3 - "$scratch" "$unit" "$ssh_user" "$workload_user" "$port" "$listen_address" <<'PY'
import json
from pathlib import Path
import socket
import subprocess
import sys
import time

scratch, unit, login, workload, port, address = sys.argv[1:]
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
