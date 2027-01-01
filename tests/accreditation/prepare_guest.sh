#!/usr/bin/env bash
# Build one pristine Ubuntu guest template for the current CI checkout.
set -Eeuo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
test "$(uname -m)" = x86_64
out=$(realpath -m -- "${1:?artifact output}")
revision=${2:?tested revision}
[[ "$revision" =~ ^[a-f0-9]{40}$ ]]
mkdir -m 0755 -- "$out"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
guest="$scratch/root"
started=$SECONDS
debootstrap --arch=amd64 --variant=minbase --components=main,universe \
    --keyring=/usr/share/keyrings/ubuntu-archive-keyring.gpg \
    --include=systemd-sysv,python3,python3.12-venv,linux-image-generic,initramfs-tools \
    noble "$guest" http://archive.ubuntu.com/ubuntu
test -z "$(findmnt -rn -o TARGET | awk -v dir="$guest" 'index($0,dir"/")==1')"
echo "GWAY_GUEST_TIMING debootstrap_seconds=$((SECONDS-started))"
kernel=$(find "$guest/boot" -maxdepth 1 -name 'vmlinuz-*' | sort -V | tail -1)
test -n "$kernel"
initrd="$guest/boot/initrd.img-${kernel##*/vmlinuz-}"
printf 'COMPRESS=gzip\n' > "$guest/etc/initramfs-tools/conf.d/gway-ci-template"
printf '%s\n' virtio_pci virtio_blk ext4 >> "$guest/etc/initramfs-tools/modules"
if test -f "$initrd"; then
    chroot "$guest" update-initramfs -u -k "${kernel##*/vmlinuz-}"
else
    chroot "$guest" update-initramfs -c -k "${kernel##*/vmlinuz-}"
fi
test -s "$initrd"
# The template has never booted and contains no fixture state or operator data.
rm -f -- "$guest/etc/machine-id" "$guest/var/lib/dbus/machine-id" "$guest/etc/resolv.conf" "$guest/var/lib/systemd/random-seed"
install -m0644 /dev/null "$guest/etc/machine-id"
install -m0644 /dev/null "$guest/etc/resolv.conf"
printf '%s\n' gway-ci-template > "$guest/etc/hostname"
printf '%s\n' gway-noble-amd64-template-v1 > "$guest/etc/gway-ci-guest-template"
rm -f -- "$guest/var/cache/apt/archives/"*.deb
chroot "$guest" dpkg-query -W -f='${binary:Package}\t${Version}\n' | LC_ALL=C sort > "$out/guest.packages"
printf '%s\n' "$revision" > "$out/guest.revision"
printf '%s\n' "${kernel##*/vmlinuz-}" > "$out/guest.kernel"
tar --numeric-owner --acls --xattrs -I 'zstd -T2 -3' -cf "$out/guest-root.tar.zst" -C "$guest" .
(cd "$out" && sha256sum guest-root.tar.zst guest.packages guest.revision guest.kernel > guest.sha256)
chmod 0644 "$out/"*
echo "GWAY_GUEST_TIMING template_total_seconds=$((SECONDS-started))"
