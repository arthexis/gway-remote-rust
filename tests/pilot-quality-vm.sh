#!/usr/bin/env bash
set -euo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
test "$(uname -m)" = aarch64
bpftool=${PILOT_FIXTURE_BPFTOOL:-/usr/sbin/bpftool}
"$bpftool" version
archive=${1:?archive path}
revision=${2:?reviewed revision}
app=gway-remote-rust-pilot
control=/var/lib/$app-quality
config=/etc/$app
installer=/usr/libexec/$app-quality
recovery=/usr/libexec/$app-quality-recovery
dropin=/etc/systemd/system/$app-ssh.service.d/40-recovery-loopback.conf
peer=gw-pilot-004-peer
registry=/etc/gway-mcp-providers
pin=$registry/gway_remote_rust.deployment
listener_ip=10.254.99.7
ssh_user=gway-rust-pilot-ssh
work_user=gway-rust-pilot-work
scratch=$(mktemp -d)
if nft list table ip gway_rust_pilot_004 >/dev/null 2>&1; then exit 1; fi
test -z "$(ip -o -4 address show to "$listener_ip/32")"
for path in "$control" "$config" "$installer" "$recovery" "$pin" "$config/active.json" "/var/lib/$app"; do
    test ! -e "$path"
done
cleanup() {
    if test -f "$control/transaction.json"; then
        unshare --uts bash -c 'hostname gway-004; exec "$1" --rollback' pilot "$installer" || true
    fi
    ip address del "$listener_ip/32" dev lo || true
    ip netns del "$peer" 2>/dev/null || true
    ip link del gwp004-host 2>/dev/null || true
    nft delete table ip gway_rust_pilot_004 2>/dev/null || true
    rm -f -- "$pin" "$installer" "$recovery" "$dropin"
    systemctl daemon-reload
    rm -rf -- "$scratch" "$control" "$config" "/var/lib/$app"
    userdel "$ssh_user" || true
    userdel "$work_user" || true
}
trap cleanup EXIT
install -d -m 0700 "$control"
install -d -m 0755 "$config" "$registry" /run/sshd
install -Dm0755 quality-deploy "$installer"
install -m 0600 "$archive" "$control/package.tar.gz"
useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /bin/sh "$ssh_user"
useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$work_user"
passwd -d "$ssh_user"
ssh-keygen -q -t ed25519 -N '' -f "$scratch/client"
ssh-keygen -q -t ed25519 -N '' -f "$config/ssh_host_ed25519_key"
install -m 0644 "$scratch/client.pub" "$config/authorized_keys"
ip address add "$listener_ip/32" dev lo
port=24004
sed -e "s/@PILOT_PORT@/$port/" -e "s/@PILOT_LISTEN_ADDRESS@/$listener_ip/"     packaging/linux/sshd_config.example > "$config/sshd_config"
printf '[%s]:%s %s\n' "$listener_ip" "$port" "$(cat "$config/ssh_host_ed25519_key.pub")" > "$scratch/known_hosts"

python3 - "$control" "$pin" "$installer" "$revision" "$config" "$ssh_user" "$work_user" <<'PY'
import base64, hashlib, json, os, pathlib, pwd, sys
control, pin, installer, revision, config, ssh, work = sys.argv[1:]
control, pin, installer, config = map(pathlib.Path, (control, pin, installer, config))
sha = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
checkout = f"/home/arthe/.local/share/gway-remote-rust/checkouts/{revision}"
pin.write_text(json.dumps(dict(deployment=dict(schema=1, checkout=checkout, runner=checkout + "/quality-deploy",
                                               revision=revision), sha256=sha(installer))))
plan = dict(revision=revision, sha256=sha(control / "package.tar.gz"))
os.umask(0o077)
(control / "plan.json").write_text(json.dumps(plan))
(control / "bad-plan.json").write_text(json.dumps(plan | {"sha256": "0" * 64}))
ssh, work = pwd.getpwnam(ssh), pwd.getpwnam(work)
public_key = (config / "ssh_host_ed25519_key.pub").read_text().split()[1]
fingerprint = hashlib.sha256(base64.b64decode(public_key)).hexdigest()
(config / "broker.json").write_text(json.dumps(dict(
    node="gway-987654321", address="10.254.99.7", host_key_sha256=fingerprint,
    principal="000000000000000000000001", ssh_uid=ssh.pw_uid, ssh_gid=ssh.pw_gid,
    workload_uid=work.pw_uid, workload_gid=work.pw_gid,
)))
PY
invoke() {
    unshare --uts bash -eu -c 'hostname gway-004; exec "$@"' pilot "$installer" "$1"
}
invoke_recovery() {
    unshare --uts bash -eu -c 'hostname gway-004; exec /usr/bin/python3 - "$@"' pilot \
        "$recovery" "$bpftool" "$1" <<'PY'
import runpy, sys
main = runpy.run_path(sys.argv[1])["main"]
main.__globals__["BPFTOOL"] = sys.argv[2]
main([sys.argv[3]])
PY
}
assert_previous_receipt() {
    printf '{"node":"gway-987654321","request_id":"%s","operation":"result","cursor":0}' \
        '55555555555555555555555555555555' |
        ssh -F /dev/null -oBatchMode=yes -oStrictHostKeyChecking=yes \
            -oUserKnownHostsFile="$scratch/known_hosts" -i "$scratch/client" \
            -p "$port" "$ssh_user@$listener_ip" |
        python3 -c 'import json,sys; assert json.load(sys.stdin)["status"]=="succeeded"'
}
mv "$control/plan.json" "$control/good-plan.json"
mv "$control/bad-plan.json" "$control/plan.json"
if invoke --activate; then exit 1; fi
test ! -e "$control/transaction.json"
mv "$control/good-plan.json" "$control/plan.json"

# A real broker startup failure must remove the partial install.
cp "$config/broker.json" "$scratch/good-config"
echo '{}' > "$config/broker.json"
if invoke --activate; then exit 1; fi
test ! -e "$control/transaction.json"
test ! -e "/usr/libexec/$app"
test ! -e "/etc/systemd/system/$app.service"
install -m 0600 "$scratch/good-config" "$config/broker.json"

# Kill the installer immediately after publishing the binary, before the
# directory barrier or temporary-name cleanup can run.
set +e
unshare --uts bash -eu -c 'hostname gway-004; exec /usr/bin/python3 - "$1"' pilot "$installer" <<'PYTHON'
import os, runpy, signal, sys
from pathlib import Path

namespace = runpy.run_path(sys.argv[1])
main = namespace["main"]
sync_dir = main.__globals__["sync_dir"]
binary = Path("/usr/libexec/gway-remote-rust-pilot")

def interrupt(path):
    if path == binary.parent and binary.exists():
        os.kill(os.getpid(), signal.SIGKILL)
    sync_dir(path)

main.__globals__["sync_dir"] = interrupt
main(["--activate"])
PYTHON
interrupted=$?
set -e
test "$interrupted" -eq 137
test -f "$control/transaction.json"
test "$(stat -c %h "/usr/libexec/$app")" = 1
invoke --rollback
test ! -e "$control/transaction.json"
test ! -e "/usr/libexec/$app"
invoke --activate

python3 - "$scratch" "$ssh_user" "$listener_ip" "$port" <<'PY'
import json, subprocess, sys, time
scratch, user, address, port = sys.argv[1:]
ssh = ["ssh", "-F", "/dev/null", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes",
       f"-oUserKnownHostsFile={scratch}/known_hosts", "-i", f"{scratch}/client",
       "-p", port, f"{user}@{address}"]
base = dict(node="gway-987654321", request_id="5" * 32)
def call(**fields):
    return json.loads(subprocess.check_output(ssh, input=json.dumps(base | fields).encode(), timeout=10))
assert call(operation="submit", command="exit 0")["status"] == "accepted"
for _ in range(50):
    if call(operation="result", cursor=0)["status"] == "succeeded":
        break
    time.sleep(.05)
else:
    raise AssertionError("synthetic job did not complete")
PY
ledger=/var/lib/$app/ledger.sqlite
before=$(sha256sum "$ledger")
ip netns add "$peer"
ip link add gwp004-host type veth peer name gwp004-guest
ip link set gwp004-guest netns "$peer"
ip address add 198.18.4.1/30 dev gwp004-host
ip link set gwp004-host up
ip -n "$peer" address add 198.18.4.2/30 dev gwp004-guest
ip -n "$peer" link set gwp004-guest up
ip -n "$peer" route add "$listener_ip/32" via 198.18.4.1
# Calibrate the synthetic route while the initial unguarded fixture is running.
ip netns exec "$peer" python3 - "$listener_ip" "$port" <<'PY'
import socket, sys
with socket.create_connection((sys.argv[1], int(sys.argv[2])), timeout=3):
    pass
PY

# Recover the same artifact after loss of the ephemeral address.
systemctl stop "$app-ssh.service" "$app.service"
cp "$config/active.json" "$scratch/initial-receipt"
ip address del "$listener_ip/32" dev lo
install -Dm0755 quality-deploy "$recovery"
ledger_id=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["ledger_id"])' "$control/ledger-identity-$revision.json")
printf '{"revision":"%s","reservation":"hosted-fixture","address":"10.254.99.7/32","interface":"lo","ledger_id":"%s"}\n' \
    "$revision" "$ledger_id" > "$control/listener-recovery.json"
install -Dm0644 packaging/linux/40-recovery-loopback.conf "$dropin"
systemctl daemon-reload

# Let the existing broker create a second valid ledger at the same path.
mv "$ledger" "$scratch/original-ledger"
systemctl start "$app.service"
for _ in {1..50}; do
    if test -S "/run/$app/requests.sock"; then break; fi
    sleep 0.1
done
test -S "/run/$app/requests.sock"
systemctl stop "$app.service"
if invoke_recovery --recover-listener 2>"$scratch/substituted-ledger.error"; then exit 1; fi
grep -F "pilot ledger identity mismatch" "$scratch/substituted-ledger.error"
test ! -e "$control/listener-network.json"
cmp "$config/active.json" "$scratch/initial-receipt"
mv "$scratch/original-ledger" "$ledger"
chmod 0600 "$control/listener-recovery.json"

# A colliding address is unowned even when already present on loopback.
ip address add "$listener_ip/32" dev lo
if invoke_recovery --recover-listener; then exit 1; fi
test ! -e "$control/listener-network.json"
ip -o -4 address show to "$listener_ip/32" | grep -q ' lo '
ip address del "$listener_ip/32" dev lo

if systemctl --version | grep -qF '+BPF_FRAMEWORK'; then
if ! invoke_recovery --recover-listener; then
    journalctl -b -u "$app-ssh.service" -u "$app.service" -n 25 --no-pager || true
    "$bpftool" version || true
    exit 1
fi
test "$(sha256sum "$ledger")" = "$before"
assert_previous_receipt
cmp "$scratch/initial-receipt" "$control/activation-$(sha256sum "$scratch/initial-receipt" | cut -d' ' -f1).json"
cp "$config/active.json" "$scratch/recovered-receipt"
invoke_recovery --recover-listener
cmp "$config/active.json" "$scratch/recovered-receipt"

# Deliver to the loopback address on a different interface. Linux may
# deliver such traffic to a local socket absent the scoped ingress guard.
ip netns exec "$peer" python3 - "$listener_ip" "$port" <<'PY'
import socket, sys
try:
    with socket.create_connection((sys.argv[1], int(sys.argv[2])), timeout=1):
        raise AssertionError("pilot port is exposed on non-loopback ingress")
except TimeoutError:
    pass
PY
ip netns del "$peer"

# Model a reboot clearing the address, packet filter and service processes
# while the protected registration and runtime ownership evidence survive.
systemctl stop "$app-ssh.service" "$app.service"
ip address del "$listener_ip/32" dev lo
nft delete table ip gway_rust_pilot_004
printf '%s\n' 0826c970-2125-4678-9c59-ec727861a0cf > "$scratch/next-boot"
unshare --uts bash -eu -c 'hostname gway-004; exec /usr/bin/python3 - "$@"' pilot \
    "$recovery" "$scratch/next-boot" "$bpftool" <<'PY'
import runpy, sys
from pathlib import Path
main = runpy.run_path(sys.argv[1])["main"]
main.__globals__["BOOT_ID"] = Path(sys.argv[2])
main.__globals__["BPFTOOL"] = sys.argv[3]
main(["--recover-listener"])
PY
assert_previous_receipt
cmp "$scratch/recovered-receipt" "$control/activation-$(sha256sum "$scratch/recovered-receipt" | cut -d' ' -f1).json"
# The real boot ID differs from the fixture's override. Roll back through
# the same fixture identity and verify that only the listener is stopped.
unshare --uts bash -eu -c 'hostname gway-004; exec /usr/bin/python3 - "$@"' pilot \
    "$recovery" "$scratch/next-boot" "$bpftool" <<'PY'
import runpy, sys
from pathlib import Path
main = runpy.run_path(sys.argv[1])["main"]
main.__globals__["BOOT_ID"] = Path(sys.argv[2])
main.__globals__["BPFTOOL"] = sys.argv[3]
main(["--rollback-listener-recovery"])
PY
test ! -e "$control/listener-network.json"
test -z "$(ip -o -4 address show to "$listener_ip/32")"
if nft list table ip gway_rust_pilot_004 >/dev/null 2>&1; then exit 1; fi
systemctl is-active --quiet "$app.service"
if systemctl is-active --quiet "$app-ssh.service"; then exit 1; fi
test "$(sha256sum "$ledger")" = "$before"
else
    # Noble packages systemd without the BPF framework. Require the real
    # ARM64 installer and ledger checks above, and deny before exposing it.
    if invoke_recovery --recover-listener 2>"$scratch/unsupported-kernel.error"; then exit 1; fi
    grep -F "systemd lacks the pilot loopback BPF framework" "$scratch/unsupported-kernel.error"
    test ! -e "$control/listener-network.json"
    test -z "$(ip -o -4 address show to "$listener_ip/32")"
    if nft list table ip gway_rust_pilot_004 >/dev/null 2>&1; then exit 1; fi
    if systemctl is-active --quiet "$app-ssh.service"; then exit 1; fi
    cmp "$config/active.json" "$scratch/initial-receipt"
fi
if ! invoke --rollback; then
    namei -l "$control/transaction.json" "$config/active.json" \
        "/usr/libexec/$app" "/etc/systemd/system/$app.service" \
        "/etc/systemd/system/$app-ssh.service" || true
    exit 1
fi
test ! -e "$control/transaction.json"
test ! -e "$config/active.json"
test ! -e "/usr/libexec/$app"
test ! -e "/etc/systemd/system/$app-ssh.service"
test "$(sha256sum "$ledger")" = "$before"
printf 'Official pilot runner verified archive, recovered failed activation, served SSH and preserved ledger on rollback\n'
