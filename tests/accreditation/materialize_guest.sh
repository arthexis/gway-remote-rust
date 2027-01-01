#!/usr/bin/env bash
# Materialize the verified, immutable template into a new private guest root.
set -Eeuo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(id -u)" -eq 0
template=$(realpath -- "${1:?guest template artifact}")
guest=${2:?fresh root}
revision=${3:?tested revision}
[[ "$revision" =~ ^[a-f0-9]{40}$ ]]
test ! -e "$guest"
started=$SECONDS
(cd "$template" && sha256sum --strict -c guest.sha256)
test "$(cat "$template/guest.revision")" = "$revision"
mkdir -m 0700 "$guest"
tar --numeric-owner --acls --xattrs --xattrs-include='*' -I zstd -xf "$template/guest-root.tar.zst" -C "$guest"
# Assert identity is uninitialized, no fixture state exists and the actual
# distribution package inventory matches the independently recorded build.
test "$(cat "$guest/etc/gway-ci-guest-template")" = gway-noble-amd64-template-v1
test ! -s "$guest/etc/machine-id"
test ! -e "$guest/var/lib/gway-accreditation"
test ! -e "$guest/var/lib/gway-native-fixture"
test ! -e "$guest/var/lib/gway-prior-fixture"
chroot "$guest" dpkg-query -W -f='${binary:Package}\t${Version}\n' | LC_ALL=C sort | cmp - "$template/guest.packages"
kernel=$(cat "$template/guest.kernel")
[[ "$kernel" =~ ^[0-9][a-zA-Z0-9.-]+$ ]]
test -s "$guest/boot/vmlinuz-$kernel"
test -s "$guest/boot/initrd.img-$kernel"
echo "GWAY_GUEST_TIMING materialize_seconds=$((SECONDS-started))"
