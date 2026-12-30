#!/usr/bin/env bash
# Synthetic cutover on a disposable Linux VM. Never run on a node.
set -euo pipefail
[[ ${CI:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted && $EUID == 0 ]]
export LC_ALL=C
reject() {
  if "$@"; then
    printf "%s\n" "negative control unexpectedly succeeded" >&2
    return 1
  fi
}

lab=$(mktemp -d /tmp/gway-cutover.XXXXXXXX)
old="gwold_$$"
fresh="gwnew_$$"
custodian="gwctl_$$"
sshd_pid=
socket_pid=
worker=
receipt=
cleanup() {
  for pid in "$receipt" "$worker" "$sshd_pid" "$socket_pid"; do
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  done
  for uid in "$old" "$fresh" "$custodian"; do userdel "$uid" 2>/dev/null || true; done
  rm -rf -- "$lab"
}
trap cleanup EXIT
chmod 0755 "$lab"
for uid in "$old" "$fresh" "$custodian"; do
  # These accounts exist only on the hosted disposable runner.
  useradd -U --no-create-home --home-dir "$lab" --shell /bin/bash --password '*NP*' "$uid"
done
install -d -m 0700 -o "$old" "$lab/legacy"
install -d -m 0700 -o "$fresh" "$lab/fresh"
install -d -m 0750 -g "$fresh" "$lab/relay"
install -d -m 0700 -o "$custodian" "$lab/authority"
install -d -m 0700 "$lab/archive" "$lab/keys"
touch "$lab/authority/lock"
chown "$custodian" "$lab/authority/lock"

# Independent client census: this manifest is minted separately from the
# candidate database, includes a zero-count route and records uncertainty.
printf '%s\n' 'maintenance|zero' 'ssh|legacy-test|001|succeeded|0' \
  'ssh|legacy-test|002|uncertain|' > "$lab/authority/census"
printf '%s\n' '001|legacy-test|succeeded|0' '002|legacy-test|uncertain|' > "$lab/client-receipts"
sqlite3 "$lab/legacy/ledger.db" <<'SQL'
CREATE TABLE receipts(id TEXT PRIMARY KEY, owner TEXT, state TEXT, code INTEGER);
INSERT INTO receipts VALUES ('001','legacy-test','succeeded',0),('002','legacy-test','uncertain',NULL);
SQL
chown "$old" "$lab/legacy/ledger.db"
diff -u "$lab/client-receipts" <(sqlite3 "$lab/legacy/ledger.db" \
  "SELECT id,owner,state,COALESCE(CAST(code AS TEXT),'') FROM receipts ORDER BY id")

# Hold a real old worker open until the drain is observed, then seal the
# legacy image in a directory neither relay can read or write.
runuser -u "$old" -- socat "UNIX-LISTEN:$lab/legacy/old.sock,fork" EXEC:/usr/bin/true &
worker=$!
for _ in {1..50}; do
  [[ -S $lab/legacy/old.sock ]] && break
  sleep .02
done
[[ -S $lab/legacy/old.sock ]]
runuser -u "$old" -- socat - "UNIX-CONNECT:$lab/legacy/old.sock" </dev/null
for _ in {1..50}; do
  if pgrep -u "$old" >/dev/null; then break; fi
  sleep .02
done
pgrep -u "$old" >/dev/null
pkill -TERM -u "$old"
wait "$worker" || true
worker=
rm -f -- "$lab/legacy/old.sock"
reject runuser -u "$old" -- socat - "UNIX-CONNECT:$lab/legacy/old.sock" </dev/null >/dev/null 2>&1
reject pgrep -u "$old" >/dev/null
mv "$lab/legacy/ledger.db" "$lab/archive/ledger.db"
chown root:root "$lab/archive/ledger.db"
chmod 0400 "$lab/archive/ledger.db"
sha256sum "$lab/archive/ledger.db" > "$lab/authority/archive.sha"
sync -f "$lab/authority"
reject runuser -u "$fresh" -- test -r "$lab/archive/ledger.db"
reject runuser -u "$old" -- test -w "$lab/archive/ledger.db"

for key in old fresh host; do
  ssh-keygen -q -t ed25519 -N '' -f "$lab/keys/$key"
done
# The replacement listener enrolls only the fresh account and key, and
# forwards an inert probe to its dedicated Unix socket.
socat "UNIX-LISTEN:$lab/relay/live.sock,mode=0660,group=$fresh,fork" \
  EXEC:/usr/bin/id > "$lab/socket.log" 2>&1 &
socket_pid=$!
for _ in {1..50}; do
  [[ -S $lab/relay/live.sock ]] && break
  sleep .02
done
[[ -S $lab/relay/live.sock ]]
cat > "$lab/probe" <<EOF
#!/bin/sh
set -eu
/usr/bin/id -u
/usr/bin/socat - UNIX-CONNECT:$lab/relay/live.sock </dev/null
EOF
chmod 0755 "$lab/probe"

install -m 0644 "$lab/keys/fresh.pub" "$lab/authorized_keys"
printf '%s %s\n' '[127.0.0.1]:40262' "$(cut -d' ' -f1-2 "$lab/keys/host.pub")" > "$lab/known_hosts"
cat > "$lab/sshd.conf" <<EOF
Port 40262
ListenAddress 127.0.0.1
HostKey $lab/keys/host
PidFile $lab/sshd.pid
AuthorizedKeysFile $lab/authorized_keys
StrictModes no
AllowUsers $fresh
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
DisableForwarding yes
PermitTTY no
UsePAM no
ForceCommand $lab/probe
EOF
/usr/sbin/sshd -t -f "$lab/sshd.conf"
/usr/sbin/sshd -D -e -f "$lab/sshd.conf" > "$lab/sshd.log" 2>&1 &
sshd_pid=$!
ssh_lab() {
  local user=$1 key=$2
  ssh -F /dev/null -p 40262 -T -i "$lab/keys/$key" -o IdentitiesOnly=yes \
    -o BatchMode=yes -o ConnectTimeout=2 -o StrictHostKeyChecking=yes \
    -o UserKnownHostsFile="$lab/known_hosts" "$user@127.0.0.1" ignored
}
identity=
for _ in {1..20}; do
  if identity=$(ssh_lab "$fresh" fresh 2>/dev/null); then break; fi
  sleep .1
done
[[ $(head -n1 <<< "$identity") == "$(id -u "$fresh")" && $identity == *"uid=0(root)"* ]]
reject runuser -u "$old" -- socat - "UNIX-CONNECT:$lab/relay/live.sock" </dev/null >/dev/null 2>&1
reject ssh_lab "$old" old >/dev/null 2>&1
reject ssh_lab "$fresh" old >/dev/null 2>&1
reject runuser -u "$old" -- test -x "$lab/relay"

write_authority() {
  runuser -u "$custodian" -- /bin/sh -eu -c '
    printf "%s\n" "$2" > "$1/next"
    sync -f "$1/next"
    mv "$1/next" "$1/current"
    sync -f "$1"
  ' sh "$lab/authority" "$1"
}
image_digest() { sha256sum "$1" | cut -d' ' -f1; }
sqlite3 "$lab/fresh/ledger.db" 'CREATE TABLE claims(id TEXT PRIMARY KEY);'
chown "$fresh" "$lab/fresh/ledger.db"
cp "$lab/fresh/ledger.db" "$lab/old-image.db"
write_authority "sealed:$(image_digest "$lab/fresh/ledger.db")"
can_start() {
  [[ $(cat "$lab/authority/current") == "sealed:$(image_digest "$1")" ]]
}
can_start "$lab/fresh/ledger.db"
reject runuser -u "$fresh" -- test -w "$lab/authority/current"

# The same authority lock covers actual receipt handoff. A concurrent
# invalidation attempt cannot acquire it while delivery is held.
(
  flock -x 9
  touch "$lab/receipt-start"
  for _ in {1..100}; do
    [[ -f $lab/release-receipt ]] && break
    sleep .02
  done
  [[ -f $lab/release-receipt ]]
  cat "$lab/client-receipts" > "$lab/delivered"
) 9> "$lab/authority/lock" &
receipt=$!
for _ in {1..100}; do
  [[ -f $lab/receipt-start ]] && break
  sleep .02
done
[[ -f $lab/receipt-start ]]
reject flock -n "$lab/authority/lock" true
touch "$lab/release-receipt"
wait "$receipt"
receipt=
cmp "$lab/client-receipts" "$lab/delivered"

# Invalidation is durable before claim. A simulated crash here leaves even
# the exact previous image ineligible after reopening the authority.
(
  flock -x 9
  write_authority dirty
  exit 69
) 9> "$lab/authority/lock" && exit 1 || [[ $? == 69 ]]
reject can_start "$lab/fresh/ledger.db"
[[ ! -e $lab/fresh/executed ]]
# Reconciliation of this synthetic fixture proves no claim committed.
[[ $(sqlite3 "$lab/fresh/ledger.db" 'SELECT count(*) FROM claims') == 0 ]]
write_authority "sealed:$(image_digest "$lab/fresh/ledger.db")"

(
  flock -x 9
  can_start "$lab/fresh/ledger.db"
  write_authority dirty
  runuser -u "$fresh" -- sqlite3 "$lab/fresh/ledger.db" "INSERT INTO claims VALUES('fresh/003')"
  reject flock -n "$lab/authority/lock" true
  # Only the still-holding controller can release this inert real command.
  runuser -u "$fresh" -- /usr/bin/touch "$lab/fresh/executed"
  write_authority "sealed:$(image_digest "$lab/fresh/ledger.db")"
) 9> "$lab/authority/lock"
[[ -f $lab/fresh/executed ]]
can_start "$lab/fresh/ledger.db"
reject can_start "$lab/old-image.db"
[[ $(sqlite3 "$lab/fresh/ledger.db" 'SELECT count(*) FROM claims') == 1 ]]

# Rollback closes the generation before dropping the replacement listener.
# It does not restore the old listener or either database.
(
  flock -x 9
  write_authority retired
  kill "$sshd_pid"
) 9> "$lab/authority/lock"
wait "$sshd_pid" || true
sshd_pid=
kill "$socket_pid"
wait "$socket_pid" || true
socket_pid=
rm -f -- "$lab/relay/live.sock"
reject can_start "$lab/fresh/ledger.db"
reject ssh_lab "$old" old >/dev/null 2>&1
reject ssh_lab "$fresh" fresh >/dev/null 2>&1
sha256sum -c "$lab/authority/archive.sha"
[[ $(sqlite3 "$lab/fresh/ledger.db" 'SELECT count(*) FROM claims') == 1 ]]
printf '%s\n' 'integrated cutover contract lab passed'
