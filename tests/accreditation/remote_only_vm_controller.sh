#!/bin/sh
# Fixed guest fixture: never execute host or network operations.
set -eu
grep -qw 'gway.fixture=remote-only-broker' /proc/cmdline
test "$(cat /etc/gway-remote-rust-ci-only)" = remote-only-broker
root=/var/lib/gway-native-fixture/export
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -m 0700 "$work/home"
export HOME="$work/home"
cd "$work"
printf '[defaults]\n' > ansible.cfg
export ANSIBLE_CONFIG="$work/ansible.cfg" ANSIBLE_LOCAL_TEMP="$work/local-tmp" ANSIBLE_REMOTE_TEMP="$work/remote-tmp"
export ANSIBLE_COLLECTIONS_PATH="$work/collections" ANSIBLE_COLLECTIONS_SCAN_SYS_PATH=false
. "$root/bootstrap/controller.sh"
prepare_ansible_controller "$root" "$root/bundle/controller" "$work"
"$controller" -B "$root/tests/accreditation/remote_only_vm_guest.py" "$controller"
