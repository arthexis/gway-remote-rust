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
    listen_address=10.254.99.6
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
client_ns=
server_ns=
veth_client=
veth_server=
client_network=()
server_network=()
cleanup() {
    if [ -n "$sshd_pid" ]; then
        kill "$sshd_pid" 2>/dev/null || true
        wait "$sshd_pid" 2>/dev/null || true
    fi
    systemctl stop "$unit" || true
    if [ -n "$client_ns" ]; then
        ip netns del "$client_ns" || true
    fi
    if [ -n "$server_ns" ]; then
        ip netns del "$server_ns" || true
    fi
    if [ -n "$veth_client" ]; then
        ip link del "$veth_client" 2>/dev/null || true
        ip link del "$veth_server" 2>/dev/null || true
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
if [ -n "$rust_client_test" ]; then
    # These IPv4 addresses exist only on disposable peers. Neither peer
    # has a default route or an address for the other on loopback.
    client_ns=gw-client-$$
    server_ns=gw-server-$$
    veth_client=gwc$$
    veth_server=gws$$
    ip netns add "$client_ns"
    ip netns add "$server_ns"
    ip link add "$veth_client" type veth peer name "$veth_server"
    ip link set "$veth_client" netns "$client_ns"
    ip link set "$veth_server" netns "$server_ns"
    ip -n "$client_ns" link set lo up
    ip -n "$server_ns" link set lo up
    ip -n "$client_ns" addr add 10.254.99.5/30 dev "$veth_client"
    ip -n "$server_ns" addr add "$listen_address/30" dev "$veth_server"
    ip -n "$client_ns" link set "$veth_client" up
    ip -n "$server_ns" link set "$veth_server" up
    test -z "$(ip -n "$client_ns" route show default)"
    test -z "$(ip -n "$server_ns" route show default)"
    ip -n "$client_ns" route get "$listen_address" | grep -F "dev $veth_client"
    # Enter only the network namespace. ip netns exec also remounts /sys,
    # hiding the broker's host cgroup mount from the lifecycle assertions.
    client_network=(nsenter --net="/run/netns/$client_ns" --)
    server_network=(nsenter --net="/run/netns/$server_ns" --)
fi
port=$("${server_network[@]}" python3 - "$listen_address" <<'PY'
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
listen_address = sys.argv[5]
# The ARM64 fixture retains its loopback listener and a private protocol
# identity. In the remote lab the enrolled address is the veth peer.
broker_address = "10.254.99.7" if listen_address == "127.0.0.1" else listen_address
config = dict(node="gway-987654321", address=broker_address,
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
"${server_network[@]}" /usr/sbin/sshd -D -e -f "$scratch/sshd_config" 2>"$scratch/sshd.log" &
sshd_pid=$!
"${client_network[@]}" python3 - "$scratch" "$unit" "$ssh_user" "$workload_user" "$port" "$listen_address" <<'PY'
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
foreign_key = (Path(scratch) / "client.pub").read_text().split()
foreign = Path(scratch) / "foreign-host"
foreign.write_text(f"[{address}]:{port} {foreign_key[0]} {foreign_key[1]}\n")
wrong_pin = [f"-oUserKnownHostsFile={foreign}" if argument.startswith("-oUserKnownHostsFile=")
             else argument for argument in remote]
mismatch = subprocess.run(wrong_pin, input=wire("submit", "a" * 32, command="exit 19"),
                          capture_output=True, timeout=10)
assert mismatch.returncode and not mismatch.stdout and b"Host key verification failed" in mismatch.stderr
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
def descendants_running():
    try:
        return len((group / "cgroup.procs").read_text().splitlines()) > 1
    except FileNotFoundError:
        return False

wait_for(descendants_running)
assert call("cancel", active)["status"] == "cancel_requested"
wait_for(lambda: terminal(active, "cancelled"))
events = group / "cgroup.events"
if events.exists():
    assert "populated 0" in events.read_text().splitlines()

subprocess.run(["systemctl", "stop", unit], check=True)
assert online()
call("submit", "4" * 32, expect_error=True, command="exit 19")
subprocess.run(["systemctl", "start", unit], check=True)
wait_for(lambda: Path(f"/run/{unit}/requests.sock").exists())
assert call("result", ok, cursor=0) == result
assert call("submit", ok, command=command)["status"] == "accepted"
print("systemd broker and pinned OpenSSH: peer UID, binding, receipt, cancellation, restart and isolated stop passed")
PY
if [ -n "$rust_client_test" ]; then
    # The pinned client replaces the executable only inside the test's
    # private mount namespace. The runner and listener keep their binaries.
    "${client_network[@]}" unshare --mount --propagation private bash -eu -c '
        mount --bind "$1" /usr/bin/ssh
        env GWAY_TEST_PILOT_CLIENT="$2" "$3" --exact openssh::real_pilot_client_submits_and_reconciles_over_dedicated_port --nocapture
    ' pilot-client "$openssh_client" "$scratch" "$rust_client_test"
fi
succeeded=yes
