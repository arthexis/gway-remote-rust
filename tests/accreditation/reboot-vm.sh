#!/usr/bin/env bash
set -Eeuo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
test "$(uname -m)" = x86_64
artifacts=$(realpath -- "${1:?fixture artifacts}")
(cd "$artifacts" && sha256sum -c owner-a.sha256 seed.sha256)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
guest="$scratch/root"
debootstrap --arch=amd64 --variant=minbase \
    --keyring=/usr/share/keyrings/ubuntu-archive-keyring.gpg \
    --include=systemd-sysv,python3,linux-image-generic,initramfs-tools \
    noble "$guest" http://archive.ubuntu.com/ubuntu
test -z "$(findmnt -rn -o TARGET | awk -v dir="$guest" 'index($0,dir"/")==1')"
lab="$guest/var/lib/gway-accreditation"
install -d -m0700 "$lab" "$lab/owner"
install -m0644 "$artifacts/owner-a.tar.gz" "$artifacts/owner-a.sha256" "$artifacts/seed.sha256" "$lab/"
install -m0755 "$artifacts/seed" "$lab/seed"
tar -xzf "$lab/owner-a.tar.gz" --no-same-owner -C "$lab/owner"
cmp "$lab/owner/commit" <(git rev-parse HEAD)
(cd "$lab/owner" && sha256sum gway-remote > "$lab/cli.sha256")
install -Dm0644 tests/accreditation/guest.py "$guest/usr/local/libexec/gway-accreditation.py"

cat > "$guest/usr/lib/systemd/system/gway-accreditation-observer.service" <<'UNIT'
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/python3 /usr/local/libexec/gway-accreditation.py observe
[Install]
WantedBy=multi-user.target
UNIT
cat > "$guest/usr/lib/systemd/system/gway-accreditation-observer.timer" <<'UNIT'
[Timer]
OnBootSec=1s
Unit=gway-accreditation-observer.service
[Install]
WantedBy=timers.target
UNIT
cat > "$guest/usr/lib/systemd/system/gway-accreditation-unrelated.service" <<'UNIT'
[Service]
ExecStart=/bin/sleep infinity
UNIT
cat > "$guest/etc/systemd/system/gway-accreditation.service" <<'UNIT'
[Unit]
Requires=gway-accreditation-unrelated.service
After=gway-accreditation-unrelated.service
[Service]
Type=oneshot
ExecStart=/usr/bin/python3 /usr/local/libexec/gway-accreditation.py run
StandardOutput=journal+console
StandardError=journal+console
[Install]
WantedBy=multi-user.target
UNIT
install -d "$guest/etc/systemd/system/multi-user.target.wants" "$guest/etc/systemd/system/timers.target.wants"
ln -s ../gway-accreditation.service "$guest/etc/systemd/system/multi-user.target.wants/"
# Starts are tested by the harness after the fixture ledger exists. The
# persistent enablement below exercises boot-time behavior under the fence.
kernel=$(find "$guest/boot" -maxdepth 1 -name 'vmlinuz-*' | sort -V | tail -1)
test -n "$kernel"
initrd="$guest/boot/initrd.img-${kernel##*/vmlinuz-}"
printf "COMPRESS=gzip\n" > "$guest/etc/initramfs-tools/conf.d/accreditation"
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
        -append 'root=/dev/vda rw console=ttyS0 systemd.show_status=1 net.ifnames=0 gway.fixture=ledger-accreditation' \
        -drive "file=$scratch/guest.img,if=virtio,format=raw" || { tail -160 "$log"; exit 1; }
    grep -F "GWAY_ACCREDITATION_BOOT_$boot" "$log" || { tail -160 "$log"; exit 1; }
done
