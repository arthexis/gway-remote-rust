#!/bin/sh
# Remote Rust owns the local offline Ansible launcher. Guest activation is
# still restricted to the pre-existing disconnected accreditation fixture.
set -eu
umask 077
unset CDPATH
root=$(cd -P "$(dirname -- "$0")" && pwd -P)
if [ "$#" -ne 1 ]; then
    printf '%s\n' 'Usage: ./deploy.sh lab | lab-broker (production activation not accredited)' >&2
    exit 2
fi
case "$1" in
    lab)
        [ "$(id -u)" -ne 0 ] || exit 2
        ;;
    lab-broker)
        # The original VM fixture authority and fixed installation scope
        # are unchanged; reject external connectivity and any other host.
        [ "$(id -u)" -eq 0 ] || exit 2
        [ "$root" = /var/lib/gway-native-fixture/export ] || exit 2
        grep -qw 'gway.fixture=remote-only-broker' /proc/cmdline || exit 2
        [ "$(cat /etc/gway-remote-rust-ci-only)" = remote-only-broker ] || exit 2
        for interface in /sys/class/net/*; do
            [ "$interface" = /sys/class/net/lo ] || exit 2
        done
        ;;
    *)
        printf '%s\n' 'Usage: ./deploy.sh lab | lab-broker (production activation not accredited)' >&2
        exit 2
        ;;
esac
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -m 0700 "$work/home"
export HOME="$work/home"
# All dependencies and verified package bytes are prepared in CI. No Git,
# network, Watchtower, installed Ansibler CLI, or Python Remote is required.
cd "$work"
printf '[defaults]\n' > ansible.cfg
export ANSIBLE_CONFIG="$work/ansible.cfg" ANSIBLE_LOCAL_TEMP="$work/local-tmp" ANSIBLE_REMOTE_TEMP="$work/remote-tmp"
export ANSIBLE_COLLECTIONS_PATH="$work/collections" ANSIBLE_COLLECTIONS_SCAN_SYS_PATH=false
. "$root/bootstrap/controller.sh"
prepare_ansible_controller "$root" "$root/bundle/controller" "$work"
if [ "$1" = lab ]; then
    "$controller" -E -s -B "$root/tests/accreditation/remote_only_stage.py" \
        --bundle "$root/bundle" --workspace "$work" \
        --playbook "$root/deployment-labs/remote-only/stage.yml" \
        --controller-python "$controller" \
        --controller-source "$controller_source" --controller-core "$controller_version"
else
    "$controller" -E -s -B "$root/tests/accreditation/remote_only_vm_guest.py" \
        "$controller" "$controller_source" "$controller_version"
fi
