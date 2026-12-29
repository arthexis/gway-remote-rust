#!/usr/bin/env bash
set -euo pipefail

# Run from the repository root, with the pinned Cargo toolchain.
output=$(realpath -m -- "${1:?output directory}")
target=$(realpath -m -- "${2:?Cargo target directory}")
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
export CARGO_TARGET_DIR="$target"
export SOURCE_DATE_EPOCH=0
export RUSTFLAGS="--remap-path-prefix=$PWD=/src --remap-path-prefix=$target=/build"
export CFLAGS="-ffile-prefix-map=$PWD=/src -ffile-prefix-map=$target=/build"

cargo build --locked --release -p remote-transport --bin gway-remote-rust-pilot
arch=$(uname -m)
install -Dm0755 "$target/release/gway-remote-rust-pilot" "$stage/usr/libexec/gway-remote-rust-pilot"
for unit in gway-remote-rust-pilot gway-remote-rust-pilot-ssh; do
    install -Dm0644 "packaging/linux/$unit.service" "$stage/usr/lib/systemd/system/$unit.service"
done
for name in broker.json.example sshd_config.example; do
    install -Dm0644 "packaging/linux/$name" "$stage/usr/share/gway-remote-rust-pilot/$name"
done
install -Dm0644 docs/pilot-004.md "$stage/usr/share/gway-remote-rust-pilot/pilot.md"
printf '%s\n' "$(git rev-parse HEAD)" > "$stage/usr/share/gway-remote-rust-pilot/commit"
readelf --version-info "$stage/usr/libexec/gway-remote-rust-pilot" |
    sed -n 's/.*Name: \(GLIBC_[[:digit:].]*\).*/\1/p' |
    sort -Vu > "$stage/usr/share/gway-remote-rust-pilot/glibc-symbols"

mkdir -p -- "$output"
archive="gway-remote-rust-pilot-linux-$arch.tar.gz"
# Keep archive metadata and file ordering reproducible.
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - -C "$stage" usr |
    gzip -n > "$output/$archive"
(cd "$output" && sha256sum "$archive" > "$archive.sha256")
