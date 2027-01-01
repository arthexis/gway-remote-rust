#!/usr/bin/env bash
set -euo pipefail
test "${CI:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
test "$(uname -m)" = x86_64
out=$(realpath -m -- "${1:?private fixture output}")
mkdir -m 0700 -- "$out"
export SOURCE_DATE_EPOCH=0

for label in a b; do
    target="$out/target-$label"
    stage="$out/stage-$label"
    mkdir -- "$stage"
    export RUSTFLAGS="--remap-path-prefix=$PWD=/src --remap-path-prefix=$target=/build"
    export CFLAGS="-ffile-prefix-map=$PWD=/src -ffile-prefix-map=$target=/build"
    cargo build --locked --release --target-dir "$target" -p remote-transport --bin gway-remote
    install -m0755 "$target/release/gway-remote" "$stage/gway-remote"
    git rev-parse HEAD > "$stage/commit"
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
        -cf - -C "$stage" commit gway-remote | gzip -n > "$out/owner-$label.tar.gz"
done
cmp "$out/owner-a.tar.gz" "$out/owner-b.tar.gz"
(cd "$out" && sha256sum owner-a.tar.gz > owner-a.sha256 && cat owner-a.sha256)

# The fixture seeder is deliberately separate from the package under test.
seed=$(cargo test --locked -p remote-ledger --test provider_catalog --no-run --message-format=json |
    python3 -c 'import json,sys; (path,)=[x["executable"] for x in map(json.loads,sys.stdin) if x.get("executable") and x["target"]["name"]=="provider_catalog"]; print(path)')
install -m0755 "$seed" "$out/seed"
(cd "$out" && sha256sum seed > seed.sha256)
