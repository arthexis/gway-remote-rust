#!/usr/bin/env bash
# Construct and boot a throwaway guest from the signed Ubuntu archive.
set -Eeuo pipefail
trap 'echo "reboot fixture failed at line $LINENO" >&2' ERR
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
test "$(uname -m)" = x86_64
scratch=$(mktemp -d)
cleanup() {
    rm -rf -- "$scratch"
}
trap cleanup EXIT
guest="$scratch/root"
debootstrap --arch=amd64 --variant=minbase \
    --keyring=/usr/share/keyrings/ubuntu-archive-keyring.gpg \
    --include=systemd-sysv,python3,linux-image-generic,initramfs-tools \
    noble "$guest" http://archive.ubuntu.com/ubuntu
test -z "$(findmnt -rn -o TARGET | awk -v dir="$guest" 'index($0,dir"/")==1')"
install -d -m0700 "$guest/var/lib/gway-rollback-reboot"
install -d -m0755 "$guest/usr/libexec" "$guest/usr/local/libexec" "$guest/etc/gway-remote-rust-pilot"
install -Dm0755 tests/pilot-ledger-rollback.py "$guest/usr/local/libexec/pilot-ledger-rollback.py"
install -Dm0755 tests/pilot-rollback-reboot-guest.py "$guest/usr/local/libexec/pilot-rollback-reboot-guest.py"
printf '%s\n' '{"enable_profiles":true}' > "$guest/etc/gway-remote-rust-pilot/broker.json"
cat > "$guest/usr/libexec/gway-remote-rust-pilot" <<'GUEST'
#!/usr/bin/python3
import json
from pathlib import Path
import sqlite3
root = Path("/var/lib/gway-rollback-reboot")
profiled = json.loads(Path("/etc/gway-remote-rust-pilot/broker.json").read_text())["enable_profiles"]
with sqlite3.connect((root / "ledger.sqlite").as_uri()+"?mode=ro", uri=True) as db:
    assert db.execute("PRAGMA user_version").fetchone()[0] == (13 if profiled else 11)
    receipt = db.execute("SELECT value FROM synthetic_receipt").fetchone()[0]
with (root / "rust-starts").open("a") as starts:
    starts.write(receipt+"\n")
GUEST
chmod 0755 "$guest/usr/libexec/gway-remote-rust-pilot"
cat > "$guest/etc/systemd/system/gway-remote-rust-pilot.service" <<'UNIT'
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/libexec/gway-remote-rust-pilot
[Install]
WantedBy=multi-user.target
UNIT
cat > "$guest/etc/systemd/system/gway-python-fixture.service" <<'UNIT'
[Service]
ExecStart=/bin/sleep infinity
UNIT
cat > "$guest/etc/systemd/system/gway-rollback-reboot.service" <<'UNIT'
[Unit]
After=gway-python-fixture.service
Requires=gway-python-fixture.service

[Service]
Type=oneshot
Environment=CI=true RUNNER_ENVIRONMENT=github-hosted
ExecStart=/usr/bin/python3 /usr/local/libexec/pilot-rollback-reboot-guest.py
StandardOutput=journal+console
StandardError=journal+console

[Install]
WantedBy=multi-user.target
UNIT
install -d "$guest/etc/systemd/system/multi-user.target.wants"
ln -s ../gway-rollback-reboot.service "$guest/etc/systemd/system/multi-user.target.wants/"
touch "$guest/var/lib/gway-rollback-reboot/.remote-ledger-writer.lock"
chmod 0600 "$guest/var/lib/gway-rollback-reboot/.remote-ledger-writer.lock"
# Pick the signed archive kernel and its matching generated initramfs.
kernel=$(find "$guest/boot" -maxdepth 1 -name 'vmlinuz-*' | sort -V | tail -1)
test -n "$kernel"
initrd="$guest/boot/initrd.img-${kernel##*/vmlinuz-}"
printf "COMPRESS=gzip\n" > "$guest/etc/initramfs-tools/conf.d/rollback-fixture"
printf '%s\n' virtio_pci virtio_blk ext4 >> "$guest/etc/initramfs-tools/modules"
if test -f "$initrd"; then
    chroot "$guest" update-initramfs -u -k "${kernel##*/vmlinuz-}"
else
    chroot "$guest" update-initramfs -c -k "${kernel##*/vmlinuz-}"
fi
test -f "$initrd"
truncate -s 4G "$scratch/guest.img"
mkfs.ext4 -q -d "$guest" "$scratch/guest.img"
accel=(-accel tcg,thread=multi -cpu max)
if test -r /dev/kvm && test -w /dev/kvm; then
    accel=(-accel kvm -cpu host)
fi
for boot in 1 2 3; do
    log="$scratch/boot-$boot.log"
    timeout 180 qemu-system-x86_64 "${accel[@]}" -m 1024 -smp 2 -nic none \
        -display none -serial "file:$log" -monitor none -no-reboot \
        -kernel "$kernel" -initrd "$initrd" \
        -append 'root=/dev/vda rw console=ttyS0 systemd.show_status=1 net.ifnames=0' \
        -drive "file=$scratch/guest.img,if=virtio,format=raw" || { tail -160 "$log"; exit 1; }
done
grep -F 'GWAY_REBOOT_RECOVERY_OK' "$scratch/boot-3.log" || { tail -160 "$scratch/boot-3.log"; exit 1; }
