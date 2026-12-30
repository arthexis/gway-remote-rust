#!/usr/bin/env bash
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
fx=/var/lib/gway-guarded-fixture
auth=/var/lib/gway-remote-rust-continuity
app=gway-remote-rust-pilot
conf=/etc/$app
db=/var/lib/$app/ledger.sqlite
relay=gway-rust-pilot-ssh
worker=gway-rust-work
addr=10.254.98.9
port=40264
old=11111111111111111111111111111111
new=22222222222222222222222222222222
request=33333333333333333333333333333333
crash_generation=44444444444444444444444444444444
crash_request=55555555555555555555555555555555
marker_dir=/var/lib/gway-guarded-marker

reject() {
    if "$@"; then echo 'guarded negative control succeeded' >&2; return 1; fi
}
start_refused() {
    # Type=exec acknowledges execve before Rust validates the checkpoint.
    systemctl start "$app.service" || true
    for _ in {1..120}; do
        if systemctl is-failed --quiet "$app.service"; then
            test ! -S "/run/$app/guarded.sock"
            test ! -S "/run/$app/requests.sock"
            return
        fi
        sleep .05
    done
    return 1
}
until_file() {
    for _ in {1..120}; do [[ -e $1 ]] && return 0; sleep .05; done
    return 1
}
seal() {
    local generation=$1 identity hash
    identity=$(sqlite3 -readonly "$db" 'SELECT id FROM ledger_identity WHERE singleton=1')
    hash=$(sha256sum "$db" | cut -d' ' -f1)
    jq -n --arg gen "$generation" --arg id "$identity" --arg hash "$hash" \
        '{version:1,generation:$gen,ledger_id:$id,image_sha256:$hash}' > "$auth/next"
    chmod 0640 "$auth/next"
    sync -f "$auth/next"
    mv "$auth/next" "$auth/activation.json"
    sync -f "$auth"
}
ssh_frame() {
    ssh -F /dev/null -oBatchMode=yes -oConnectTimeout=3 -oIdentitiesOnly=yes \
        -oStrictHostKeyChecking=yes -oUserKnownHostsFile="$fx/known" -i "$fx/$1" \
        -p "$port" "$relay@$addr"
}
result_frame() {
    printf '{"node":"gway-004","request_id":"%s","operation":"result","cursor":0}' "$request"
}

crash_before_exec() {
    install -d -m0700 -o "$worker" "$marker_dir"
    seal "$crash_generation"
    # Test-only ptrace delay holds each execve before it enters the kernel.
    # The controller tears down the actual unit while the persisted claim
    # is visible and the inert external marker is still absent.
    cat > "/etc/systemd/system/$app.service.d/95-crash-fixture.conf" <<'UNIT'
[Service]
ExecStart=
ExecStart=/usr/bin/strace -f -e trace=execve -e inject=execve:delay_enter=12s -o /var/lib/gway-remote-rust-pilot/fixture.trace /usr/libexec/gway-remote-rust-pilot broker-guarded
ReadWritePaths=/var/lib/gway-guarded-marker
UNIT
    systemctl daemon-reload
    systemctl start "$app-ssh.service"
    for _ in {1..400}; do [[ -S /run/$app/guarded.sock ]] && break; sleep .05; done
    test -S "/run/$app/guarded.sock"
    printf '{"node":"gway-004","request_id":"%s","operation":"submit","command":"touch %s/executed"}' \
        "$crash_request" "$marker_dir" | ssh_frame client >"$fx/interrupted-response" &
    local ssh_pid=$!
    local observed=
    for _ in {1..120}; do
        observed=$(sqlite3 -readonly "$db" "SELECT state FROM request_current WHERE request_id='$crash_request'" || true)
        if [[ $observed == dispatching ]]; then break; fi
        sleep .025
    done
    [[ $observed == dispatching ]]
    test ! -e "$marker_dir/executed"
    reject flock -n "$auth/fence.lock" true
    systemctl kill --kill-whom=all --signal=KILL "$app.service"
    systemctl stop "$app-ssh.service" "$app.service"
    wait "$ssh_pid" || true
    test ! -e "$marker_dir/executed"
    [[ $(sqlite3 -readonly "$db" "SELECT state FROM request_current WHERE request_id='$crash_request'") == dispatching ]]
    test -s "$auth/spent-$crash_generation"
    rm "/etc/systemd/system/$app.service.d/95-crash-fixture.conf"
    systemctl daemon-reload
    start_refused
}

phase_one() {
    mountpoint -q "$auth"
    tar -xzf "$fx/package.tar.gz" -C /
    useradd --system -U --no-create-home --home-dir /nonexistent --shell /bin/sh "$relay"
    useradd --system -U --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$worker"
    passwd -d "$relay"
    chgrp "$relay" "$auth"
    chmod 2750 "$auth"
    touch "$auth/fence.lock"
    chmod 0640 "$auth/fence.lock"

    install -d -m0755 "$conf" /run/sshd
    for key in client retired; do ssh-keygen -qt ed25519 -N '' -f "$fx/$key"; done
    ssh-keygen -qt ed25519 -N '' -f "$conf/ssh_host_ed25519_key"
    install -m0644 "$fx/client.pub" "$conf/authorized_keys"
    fingerprint=$(cut -d' ' -f2 "$conf/ssh_host_ed25519_key.pub" | base64 -d | sha256sum | cut -d' ' -f1)
    printf '[%s]:%s %s\n' "$addr" "$port" "$(cut -d' ' -f1,2 "$conf/ssh_host_ed25519_key.pub")" > "$fx/known"
    sed -e "s/@PILOT_PORT@/$port/g" -e "s/@PILOT_LISTEN_ADDRESS@/$addr/g" \
        -e 's@ relay$@ relay-guarded@' "/usr/share/$app/sshd_config.example" > "$conf/sshd_config"
    jq -n --arg host "$fingerprint" --arg address "$addr" \
        --argjson su "$(id -u "$relay")" --argjson sg "$(id -g "$relay")" \
        --argjson wu "$(id -u "$worker")" --argjson wg "$(id -g "$worker")" \
        '{node:"gway-004",address:$address,host_key_sha256:$host,principal:"111111111111111111111111",
          ssh_uid:$su,ssh_gid:$sg,workload_uid:$wu,workload_gid:$wg}' > "$conf/broker.json"
    chmod 0600 "$conf/broker.json"
    ip address add "$addr/32" dev lo

    # Provision once with the listener stopped. The guarded mode itself
    # never initializes a ledger or adopts a path without continuity.
    systemctl daemon-reload
    systemctl start "$app.service"
    until_file "/run/$app/requests.sock"
    systemctl stop "$app.service"
    cp "$db" "$fx/pre-claim.db"
    jq '.guarded=true' "$conf/broker.json" > "$conf/next"
    cat "$conf/next" > "$conf/broker.json"
    rm "$conf/next"
    install -d "/etc/systemd/system/$app.service.d"
    cat > "/etc/systemd/system/$app.service.d/90-guarded-fixture.conf" <<'UNIT'
[Unit]
RequiresMountsFor=/var/lib/gway-remote-rust-continuity
[Service]
ExecStart=
ExecStart=/usr/libexec/gway-remote-rust-pilot broker-guarded
ReadWritePaths=/var/lib/gway-remote-rust-continuity
UNIT
    systemctl daemon-reload
    start_refused
    seal "$old"
    systemctl start "$app-ssh.service"
    until_file "/run/$app/guarded.sock"
    test -s "$auth/spent-$old"
    if result_frame | ssh_frame retired > "$fx/retired.out" 2>"$fx/retired.err"; then exit 1; fi
    grep -qi 'permission denied' "$fx/retired.err"
    printf '{"node":"gway-004","request_id":"%s","operation":"submit","command":"test $(id -u) -eq %s"}' \
        "$request" "$(id -u "$worker")" | ssh_frame client | jq -e '.status == "accepted"'
    for _ in {1..80}; do
        receipt=$(result_frame | ssh_frame client)
        [[ $(jq -r .status <<< "$receipt") == succeeded ]] && break
        sleep .05
    done
    [[ $(jq -r .status <<< "$receipt") == succeeded ]]
    # Revoke with the actual broker and SSH listener still running.
    (
        flock -x 9
        touch "$auth/revoked-$old"
        sync -f "$auth"
    ) 9< "$auth/fence.lock"
    systemctl is-active --quiet "$app.service"
    if result_frame | ssh_frame client; then exit 1; fi
    systemctl stop "$app-ssh.service" "$app.service"
    seal "$new"
    cp "$db" "$fx/latest.db"
    cp "$fx/pre-claim.db" "$db"
    start_refused
    test ! -e "$auth/spent-$new"
    cp "$fx/latest.db" "$db"
    systemctl start "$app-ssh.service"
    until_file "/run/$app/guarded.sock"
    result_frame | ssh_frame client | jq -e '.status == "succeeded"'
    test -s "$auth/spent-$new"
    # Leave the interrupted generation consumed over a real guest reboot.
    systemctl stop "$app-ssh.service" "$app.service"
    crash_before_exec
    cp "$db" "$fx/latest.db"
    sha256sum "$db" > "$fx/latest.sha"
    cat /proc/sys/kernel/random/boot_id > "$fx/first-boot"
    sync
    echo GWAY_GUARDED_FIRST_BOOT_OK >/dev/ttyS0
    systemctl reboot --no-block
}

phase_two() {
    mountpoint -q "$auth"
    [[ $(cat /proc/sys/kernel/random/boot_id) != "$(cat "$fx/first-boot")" ]]
    test -s "$auth/spent-$old"
    test -s "$auth/spent-$new"
    test -f "$auth/revoked-$old"
    test -s "$auth/spent-$crash_generation"
    test ! -e "$marker_dir/executed"
    [[ $(sqlite3 -readonly "$db" "SELECT state FROM request_current WHERE request_id='$crash_request'") == dispatching ]]
    start_refused
    test ! -S "/run/$app/guarded.sock"
    test ! -S "/run/$app/requests.sock"
    sha256sum -c "$fx/latest.sha"
    cmp "$fx/latest.db" "$db"
    echo GWAY_GUARDED_REBOOT_OK >/dev/ttyS0
    systemctl poweroff --no-block
}

if [[ -f $fx/first-boot ]]; then
    phase_two
else
    phase_one
fi
