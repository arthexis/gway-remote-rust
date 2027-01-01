#!/usr/bin/env bash
# Build an isolated Linux guest, then run the fixed native service fixture.
set -Eeuo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
test "$(uname -m)" = x86_64
exported=$(realpath -- "${1:?verified offline bundle}")
test ! -e "$exported/.git"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
guest="$scratch/root"
debootstrap --arch=amd64 --variant=minbase --components=main,universe \
    --keyring=/usr/share/keyrings/ubuntu-archive-keyring.gpg \
    --include=systemd-sysv,python3,python3.12-venv,linux-image-generic,initramfs-tools \
    noble "$guest" http://archive.ubuntu.com/ubuntu
test -z "$(findmnt -rn -o TARGET | awk -v dir="$guest" 'index($0,dir"/")==1')"
lab="$guest/var/lib/gway-native-fixture"
install -d -m0700 "$lab"
cp -a "$exported" "$lab/export"
chown -R 0:0 "$lab"
printf '%s\n' remote-only-broker > "$guest/etc/gway-remote-rust-ci-only"
chmod 0600 "$guest/etc/gway-remote-rust-ci-only"
# Fixed synthetic local-only identity; the SSH listener is never installed.
printf '%s\n' '{"node":"gway-987654321","address":"10.254.99.7","host_key_sha256":"abababababababababababababababababababababababababababababababab","principal":"000000000000000000000001","ssh_uid":1101,"ssh_gid":1101,"workload_uid":1102,"workload_gid":1102}' > "$lab/broker.json"
chmod 0600 "$lab/broker.json"
install -d -m0755 "$guest/var/lib/gway-prior-fixture"
printf '%s\n' 'prior receiver fixture' > "$guest/var/lib/gway-prior-fixture/identity"
cat > "$guest/etc/systemd/system/gway-native-prior-fixture.service" <<'UNIT'
[Service]
ExecStart=/usr/bin/python3 -m http.server --bind 127.0.0.1 --directory /var/lib/gway-prior-fixture 18765
UNIT
cat > "$guest/etc/systemd/system/gway-native-fixture.service" <<'UNIT'
[Unit]
Description=Native Remote Rust isolated broker lifecycle
Requires=gway-native-prior-fixture.service
After=gway-native-prior-fixture.service
OnFailure=poweroff.target
[Service]
Type=oneshot
TimeoutStartSec=360
ExecStart=/bin/sh /var/lib/gway-native-fixture/export/tests/accreditation/remote_only_vm_controller.sh
StandardOutput=journal+console
StandardError=journal+console
[Install]
WantedBy=multi-user.target
UNIT
install -d "$guest/etc/systemd/system/multi-user.target.wants"
ln -s ../gway-native-fixture.service "$guest/etc/systemd/system/multi-user.target.wants/"
kernel=$(find "$guest/boot" -maxdepth 1 -name 'vmlinuz-*' | sort -V | tail -1)
test -n "$kernel"
initrd="$guest/boot/initrd.img-${kernel##*/vmlinuz-}"
printf 'COMPRESS=gzip\n' > "$guest/etc/initramfs-tools/conf.d/native-fixture"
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
for boot in 1 2; do
    log="$scratch/boot-$boot.log"
    timeout 420 qemu-system-x86_64 "${accel[@]}" -m 1536 -smp 2 -nic none \
        -display none -serial "file:$log" -monitor none -no-reboot \
        -kernel "$kernel" -initrd "$initrd" \
        -append 'root=/dev/vda rw console=ttyS0 systemd.show_status=1 net.ifnames=0 gway.fixture=remote-only-broker' \
        -drive "file=$scratch/guest.img,if=virtio,format=raw" || { tail -160 "$log"; exit 1; }
    grep -F "GWAY_NATIVE_BROKER_BOOT_$boot" "$log" || { tail -160 "$log"; exit 1; }
done
