#!/bin/sh
# Compatibility entrypoint for existing disconnected guest fixtures only.
set -eu
exec /var/lib/gway-native-fixture/export/deploy.sh lab-broker
