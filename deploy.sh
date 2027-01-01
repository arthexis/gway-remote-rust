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
python3.12 -I -m venv "$work/controller"
controller="$work/controller/bin/python"
PIP_CONFIG_FILE=/dev/null "$controller" -I -m pip install --disable-pip-version-check \
    --isolated --no-index --require-hashes --only-binary=:all: \
    --find-links "$root/bundle/controller" -r "$root/bundle/controller/requirements-runtime.txt"
cd "$work"
printf '[defaults]\n' > ansible.cfg
export ANSIBLE_CONFIG="$work/ansible.cfg" ANSIBLE_LOCAL_TEMP="$work/local-tmp" ANSIBLE_REMOTE_TEMP="$work/remote-tmp"
"$controller" "$root/tests/accreditation/remote_only_stage.py" \
    --bundle "$root/bundle" --workspace "$work" \
    --playbook "$root/deployment-labs/remote-only/stage.yml" \
    --ansible "$work/controller/bin/ansible-playbook"
