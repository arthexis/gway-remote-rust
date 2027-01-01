#!/bin/sh
# Remote Rust self-deployment bundle, disposable staging increment only.
set -eu
umask 077
unset CDPATH
if [ "$#" -ne 1 ] || [ "$1" != lab ]; then
    printf '%s\n' 'Usage: ./deploy.sh lab (host activation is not yet accredited)' >&2
    exit 2
fi
root=$(cd -P "$(dirname -- "$0")" && pwd -P)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -m 0700 "$work/home"
export HOME="$work/home"
# Controller wheels and the package are prepared in CI. No Git, network,
# Watchtower, installed Ansibler CLI, or Python Remote package is required.
cd "$work"
printf '[defaults]\n' > ansible.cfg
export ANSIBLE_CONFIG="$work/ansible.cfg" ANSIBLE_LOCAL_TEMP="$work/local-tmp" ANSIBLE_REMOTE_TEMP="$work/remote-tmp"
export ANSIBLE_COLLECTIONS_PATH="$work/collections" ANSIBLE_COLLECTIONS_SCAN_SYS_PATH=false
. "$root/bootstrap/controller.sh"
prepare_ansible_controller "$root" "$root/bundle/controller" "$work"
"$controller" -E -s -B "$root/tests/accreditation/remote_only_stage.py" \
    --bundle "$root/bundle" --workspace "$work" \
    --playbook "$root/deployment-labs/remote-only/stage.yml" \
    --controller-python "$controller"
