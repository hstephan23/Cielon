#!/usr/bin/env bash
# Exercise the real overlay using the same app and fixtures as the standard UI.
set -euo pipefail
cd "$(dirname "$0")/.."
zgx="${1:-zgx}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp -R ui "$tmp/ui"
cp -R ui/templates/cielon-liquid/. "$tmp/ui/"
cp tests/liquid/liquid_fixture.luau "$tmp/ui/"
cp tests/liquid/liquid.test.luau "$tmp/ui/tests/"
for scenario in \
  "Liquid:" \
  "waiting: Liquid recovery" \
  "Stop interrupts the running turn" \
  "While agent is working setting controls" \
  "a file picked goes as its mention" \
  "round trip: an attachment picked" \
  "comment layout:" \
  "a split: a send from the window's composer" \
  "a split: the other pane focused"; do
  "$zgx" test "$tmp/ui" "$scenario" 2>&1 | tee "$tmp/test.log"
  grep -Eq '^[1-9][0-9]* passed, 0 failed$' "$tmp/test.log"
done
