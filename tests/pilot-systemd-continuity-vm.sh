#!/usr/bin/env bash
# Hosted disposable VM only. Uses actual packaged systemd services.
set -euo pipefail
[[ ${CI:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted && $EUID == 0 ]]
package=$(realpath -- "${1:?package}")
work=$(mktemp -d /tmp/gway-systemd-cutover.XXXXXXXX)
config=/etc/gway-remote-rust-pilot
state=/var/lib/gway-remote-rust-pilot
authority=/var/lib/gway-continuity-fixture
runtime=/run/gway-remote-rust-pilot
app=gway-remote-rust-pilot
ssh_user=gway-rust-pilot-ssh
worker=gway-rust-pilot-worker
custodian=gway-rust-fixture-custodian
retired=gway-rust-fixture-retired
binary=/usr/libexec/gway-remote-rust-pilot
ledger=$state/ledger.sqlite
endpoint=10.254.98.9
port=40263
request=21212121212121212121212121212121
ssh_job=
cleanup() {
  rc=$?
  if (( rc != 0 )); then
    journalctl --no-pager -n 80 -u "$app.service" -u "$app-ssh.service" || true
  fi
  touch "$authority/signal/release" 2>/dev/null || true
  if [[ -n $ssh_job ]]; then kill "$ssh_job" 2>/dev/null || true; wait "$ssh_job" || true; fi
  systemctl stop "$app-ssh.service" "$app.service" || true
  ip address del "$endpoint/32" dev lo 2>/dev/null || true
  rm -rf -- "$work" "$authority"
  return "$rc"
}
trap cleanup EXIT
reject() {
  if "$@"; then
    printf '%s\n' 'negative control unexpectedly succeeded' >&2
    return 1
  fi
}
until_file() {
  for _ in {1..120}; do
    [[ -e $1 ]] && return 0
    sleep .05
  done
  return 1
}
test ! -e "$config"
test ! -e "$state"
test ! -e "$authority"
ip address add "$endpoint/32" dev lo
mkdir -m 0755 "$config"
mkdir -m 0755 "$authority"
mkdir -m 0755 /run/sshd 2>/dev/null || test -d /run/sshd
tar -xzf "$package" -C /
for name in "$ssh_user" "$worker" "$custodian" "$retired"; do
  useradd -U --system --no-create-home --home-dir /nonexistent --shell /bin/sh "$name"
done
passwd -d "$ssh_user"
install -d -m0750 -o "$custodian" -g root "$authority/private"
install -d -m0770 -g "$ssh_user" "$authority/signal"
touch "$authority/fence"
chmod 0644 "$authority/fence"
for key in new old; do
  ssh-keygen -qt ed25519 -N '' -f "$work/$key"
done
ssh-keygen -qt ed25519 -N '' -f "$config/ssh_host_ed25519_key"
install -m0644 "$work/new.pub" "$config/authorized_keys"
fingerprint=$(cut -d' ' -f2 "$config/ssh_host_ed25519_key.pub" | base64 -d | sha256sum | cut -d' ' -f1)
printf '[%s]:%s %s\n' "$endpoint" "$port" "$(cut -d' ' -f1,2 "$config/ssh_host_ed25519_key.pub")" > "$work/known"
sed -e "s/@PILOT_PORT@/$port/g" -e "s/@PILOT_LISTEN_ADDRESS@/$endpoint/g" \
    -e "s@^ForceCommand .*@ForceCommand /usr/local/libexec/gway-fixture-relay@" \
    "/usr/share/$app/sshd_config.example" > "$config/sshd_config"
jq -n --arg host "$fingerprint" --arg address "$endpoint" --argjson su "$(id -u "$ssh_user")" \
  --argjson sg "$(id -g "$ssh_user")" --argjson wu "$(id -u "$worker")" --argjson wg "$(id -g "$worker")" \
  '{node:"gway-004",address:$address,host_key_sha256:$host,principal:"111111111111111111111111",
    ssh_uid:$su,ssh_gid:$sg,workload_uid:$wu,workload_gid:$wg}' > "$config/broker.json"
chmod 0600 "$config/broker.json"

# Provision a fresh stopped image once with no installed listener.
systemctl daemon-reload
systemctl start "$app.service"
until_file "$runtime/requests.sock"
systemctl stop "$app.service"
test -s "$ledger"
cp "$ledger" "$work/older.db"
printf '%s\n' 'synthetic retired receipt, original authority retained' > "$authority/private/archive"
chown "$custodian" "$authority/private/archive"
chmod 0400 "$authority/private/archive"
sha256sum "$authority/private/archive" > "$work/archive.sha"
reject runuser -u "$worker" -- test -r "$authority/private/archive"

install -d /usr/local/libexec
cat > /usr/local/libexec/gway-fixture-start <<'START'
#!/usr/bin/env bash
set -euo pipefail
root=/var/lib/gway-continuity-fixture
db=/var/lib/gway-remote-rust-pilot/ledger.sqlite
exec 9< "$root/fence"
flock -s 9
test -f "$db"
for sidecar in -wal -shm -journal; do test ! -e "$db$sidecar"; done
[[ $(cat "$root/private/checkpoint") == "sealed:$(sha256sum "$db" | cut -d' ' -f1)" ]]
START
cat > /usr/local/libexec/gway-fixture-relay <<'RELAY'
#!/usr/bin/env bash
set -euo pipefail
root=/var/lib/gway-continuity-fixture
exec 9< "$root/fence"
flock -s 9
test -f "$root/admit"
# Actual relay runs under the enrolled listener UID. Keep the shared
# lease after its stdout flush until the test acknowledges the handoff.
/usr/libexec/gway-remote-rust-pilot relay
if [[ -f $root/signal/hold ]]; then
  touch "$root/signal/handoff"
  for _ in {1..160}; do
    [[ -f $root/signal/release ]] && exit 0
    sleep .05
  done
  exit 1
fi
RELAY
chmod 0755 /usr/local/libexec/gway-fixture-{start,relay}
mkdir -p "/etc/systemd/system/$app.service.d"
printf '[Service]\nExecStartPre=/usr/local/libexec/gway-fixture-start\n' > "/etc/systemd/system/$app.service.d/90-fixture.conf"
systemctl daemon-reload

checkpoint() {
  runuser -u "$custodian" -- sh -eu -c '
    printf "%s\n" "$2" > "$1/next"
    sync -f "$1/next"
    mv "$1/next" "$1/checkpoint"
    sync -f "$1"
  ' sh "$authority/private" "$1"
}
seal() { checkpoint "sealed:$(sha256sum "$ledger" | cut -d' ' -f1)"; }
ssh_frame() {
  ssh -F /dev/null -oBatchMode=yes -oConnectTimeout=3 -oStrictHostKeyChecking=yes \
    -oUserKnownHostsFile="$work/known" -oIdentitiesOnly=yes -i "$work/$1" -p "$port" "$ssh_user@$endpoint"
}
result_frame() {
  printf '{"node":"gway-004","request_id":"%s","operation":"result","cursor":0}' "$request"
}
reject systemctl start "$app.service"
seal
systemctl start "$app-ssh.service"
until_file "$runtime/requests.sock"
touch "$authority/admit"
if result_frame | ssh_frame old 2>"$work/old-key.stderr"; then exit 1; fi
grep -qi 'permission denied' "$work/old-key.stderr"

# Invalidate restart eligibility before sending the only synthetic submit.
# A durable dirty checkpoint is never accepted as a restart permit.
(
  flock -x 9
  checkpoint dirty
) 9< "$authority/fence"
printf '{"node":"gway-004","request_id":"%s","operation":"submit","command":"test $(id -u) -eq %s"}' "$request" "$(id -u "$worker")" \
  | ssh_frame new | jq -e '.status == "accepted"'
for _ in {1..80}; do
  receipt=$(result_frame | ssh_frame new)
  [[ $(jq -r .status <<< "$receipt") == succeeded ]] && break
  sleep .05
done
[[ $(jq -r .status <<< "$receipt") == succeeded ]]

# Provide the retired UID with socket DAC access for this check only. Use
# the same valid result frame as the enrolled SSH positive control so
# empty input or a malformed frame cannot explain the denial.
runuser -u "$retired" -g "$ssh_user" -- test -w "$runtime/requests.sock"
if result_frame | runuser -u "$retired" -g "$ssh_user" -- "$binary" relay > "$work/retired-peer"; then
  printf '%s\n' 'broker admitted a retired UID with socket-group access' >&2
  exit 1
fi
[[ ! -s $work/retired-peer ]]
result_frame | ssh_frame new | jq -e '.status == "succeeded"'
printf '%s\n' 'broker refused a valid receipt request from the retired UID with socket DAC access'

# Revocation is blocked while the real SSH forced relay has an active
# reply session, even after the Rust relay emitted its result.
touch "$authority/signal/hold"
result_frame | ssh_frame new > "$work/receipt" &
ssh_job=$!
until_file "$authority/signal/handoff"
reject flock -n "$authority/fence" true
touch "$authority/signal/release"
wait "$ssh_job"
ssh_job=
jq -e '.status == "succeeded"' "$work/receipt"
(
  flock -x 9
  rm "$authority/admit"
) 9< "$authority/fence"
rm "$authority/signal/hold"
if result_frame | ssh_frame new; then exit 1; fi

systemctl stop "$app-ssh.service" "$app.service"
reject systemctl start "$app.service"
seal
mv "$authority/private/checkpoint" "$authority/private/held"
reject systemctl start "$app.service"
mv "$authority/private/held" "$authority/private/checkpoint"
printf '%s\n' 'broker startup remained closed with no checkpoint record'
cp "$ledger" "$work/latest.db"
cp "$work/older.db" "$ledger"
reject systemctl start "$app.service"
cp "$work/latest.db" "$ledger"
systemctl start "$app-ssh.service"
until_file "$runtime/requests.sock"
touch "$authority/admit"
result_frame | ssh_frame new | jq -e '.status == "succeeded"'

(
  flock -x 9
  rm "$authority/admit"
  checkpoint retired
) 9< "$authority/fence"
systemctl stop "$app-ssh.service" "$app.service"
reject systemctl start "$app.service"
sha256sum -c "$work/archive.sha"
cmp "$work/latest.db" "$ledger"
printf '%s\n' 'rust systemd continuity lab passed'
