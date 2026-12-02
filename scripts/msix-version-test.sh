#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Tests scripts/msix-version.sh: git describe → the version the Store accepts.
set -euo pipefail
cd "$(dirname "$0")"
failed=0
expect() {
  local want=$1
  shift
  local got
  got=$(./msix-version.sh "$@" 2>/dev/null) || got=refused
  if [[ $got != "$want" ]]; then
    echo "msix-version.sh $*: want $want, got $got"
    failed=1
  fi
}
expect 1.4.0.0 --release v0.4.0
expect 1.12.3.0 --release v0.12.3
expect 2.0.0.0 --release v1.0.0
expect refused --release v0.4.0-3-gabc1234
expect refused --release v0.4.0-dirty
expect refused --release abc1234
expect refused --release v0.70000.0
expect refused --release v65535.0.0
expect 1.4.0.0 v0.4.0-3-gabc1234-dirty
expect 1.0.0.0 abc1234
expect 1.0.0.0 abc1234-dirty
exit "$failed"
