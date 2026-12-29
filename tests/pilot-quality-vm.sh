#!/usr/bin/env bash
set -euo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
test "$(uname -m)" = aarch64
archive=${1:?archive path}
revision=${2:?reviewed revision}
app=gway-remote-rust-pilot
control=/var/lib/$app-quality
config=/etc/$app
installer=/usr/libexec/$app-quality
registry=/etc/gway-mcp-providers
pin=$registry/gway_remote_rust.deployment
listener_ip=10.254.99.7
ssh_user=gway-rust-pilot-ssh
work_user=gway-rust-pilot-work
scratch=$(mktemp -d)
for path in "$control" "$config" "$installer" "$pin" "$config/active.json" "/var/lib/$app"; do
    test ! -e "$path"
done
cleanup() {
    if test -f "$control/transaction.json"; then
        unshare --uts bash -c 'hostname gway-004; exec "$1" --rollback' pilot "$installer" || true
    fi
    ip address del "$listener_ip/32" dev lo || true
    rm -f -- "$pin" "$installer"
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
port=$(python3 - "$listener_ip" <<'PY'
import socket, sys
with socket.socket() as sock:
    sock.bind((sys.argv[1], 0))
    print(sock.getsockname()[1])
PY
)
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
