#!/usr/bin/env bash
# Boot the legacy pilot in an isolated guest without a network device.
set -Eeuo pipefail
trap 'echo "reboot fixture failed at line $LINENO" >&2' ERR
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
test "$(uname -m)" = x86_64
archive=$(realpath -- "${1:?pilot package}")
revision=${2:?pilot commit}
scratch=$(mktemp -d)
cleanup() {
    rm -rf -- "$scratch"
}
trap cleanup EXIT
guest="$scratch/root"
debootstrap --arch=amd64 --variant=minbase \
    --keyring=/usr/share/keyrings/debian-archive-keyring.gpg \
    --include=systemd-sysv,python3,linux-image-amd64,initramfs-tools,bpftool,libbpf1,openssh-server,openssh-client,nftables,iproute2 \
    trixie "$guest" https://deb.debian.org/debian /usr/share/debootstrap/scripts/sid
test -z "$(findmnt -rn -o TARGET | awk -v dir="$guest" 'index($0,dir"/")==1')"
install -d -m0700 "$guest/var/lib/gway-listener-reboot"
printf '%s\n' gway-004 > "$guest/etc/hostname"
install -Dm0755 quality-deploy "$guest/usr/libexec/gway-remote-rust-pilot-quality"
install -Dm0755 quality-deploy "$guest/usr/libexec/gway-remote-rust-pilot-quality-recovery"
install -Dm0755 tests/pilot-listener-reboot-guest.py "$guest/usr/local/libexec/pilot-listener-reboot-guest.py"
install -Dm0644 packaging/linux/gway-remote-rust-pilot-recovery.service \
    "$guest/etc/systemd/system/gway-remote-rust-pilot-recovery.service"
install -Dm0600 "$archive" "$guest/var/lib/gway-remote-rust-pilot-quality/package.tar.gz"
install -Dm0644 packaging/linux/sshd_config.example "$guest/var/lib/gway-listener-reboot/sshd_config.example"
install -Dm0644 packaging/linux/40-recovery-loopback.conf "$guest/var/lib/gway-listener-reboot/40-recovery-loopback.conf"
printf '%s\n' "$revision" > "$guest/var/lib/gway-listener-reboot/revision"
install -d -m0700 "$guest/var/lib/gway-remote-rust-pilot-quality"
cat > "$guest/etc/nftables.conf" <<'NFT'
flush ruleset
table ip reboot_fixture {
}
NFT
cat > "$guest/etc/systemd/system/gway-python-fixture.service" <<'UNIT'
[Service]
ExecStart=/bin/sleep infinity
UNIT
cat > "$guest/etc/systemd/system/gway-listener-reboot-test.service" <<'UNIT'
[Unit]
After=gway-python-fixture.service gway-remote-rust-pilot-recovery.service nftables.service
Wants=gway-python-fixture.service nftables.service
OnFailure=poweroff.target

[Service]
Type=oneshot
ExecStart=/usr/bin/python3 /usr/local/libexec/pilot-listener-reboot-guest.py
StandardOutput=journal+console
StandardError=journal+console

[Install]
WantedBy=multi-user.target
UNIT
install -d "$guest/etc/systemd/system/multi-user.target.wants"
ln -s ../gway-listener-reboot-test.service "$guest/etc/systemd/system/multi-user.target.wants/"
# Pick the signed archive kernel and its matching generated initramfs.
kernel=$(find "$guest/boot" -maxdepth 1 -name 'vmlinuz-*' | sort -V | tail -1)
test -n "$kernel"
initrd="$guest/boot/initrd.img-${kernel##*/vmlinuz-}"
printf "COMPRESS=gzip\n" > "$guest/etc/initramfs-tools/conf.d/listener-fixture"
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
    timeout 180 qemu-system-x86_64 "${accel[@]}" -m 1024 -smp 2 -nic none \
        -display none -serial "file:$log" -monitor none -no-reboot \
        -kernel "$kernel" -initrd "$initrd" \
        -append 'root=/dev/vda rw console=ttyS0 systemd.show_status=1 net.ifnames=0' \
        -drive "file=$scratch/guest.img,if=virtio,format=raw" || { tail -160 "$log"; exit 1; }
    if test "$boot" -eq 1; then
        grep -F 'GWAY_LISTENER_FIRST_BOOT_OK' "$log" || { tail -160 "$log"; exit 1; }
    fi
done
grep -F 'GWAY_LISTENER_REBOOT_OK' "$scratch/boot-2.log" || { tail -160 "$scratch/boot-2.log"; exit 1; }
