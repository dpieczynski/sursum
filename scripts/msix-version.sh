#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Prints the MSIX package version (ADR 0033) for a `git describe` of this repository.
#
# The Store wants four numbers, each at most 65535, the first not 0 and the fourth 0 (it is the
# Store's own), and every submission higher than the last. Our tags are `vX.Y.Z` with X = 0 for
# now, so the package's version is (X+1).Y.Z.0: v0.4.0 is 1.4.0.0, v1.0.0 will be 2.0.0.0. The
# program's own "O programie" keeps showing the tag.
#
# Usage: scripts/msix-version.sh [--release] <git describe>
#   --release  the build must be exactly a tag (vX.Y.Z), as in the release workflow.
# Without --release, a commit after a tag gets that tag's version and a commit with no tag in
# reach (CI's shallow checkout) gets 1.0.0.0: only the release's package goes to the Store.
set -euo pipefail
release=false
if [[ ${1:-} == --release ]]; then
  release=true
  shift
fi
describe=${1:?usage: msix-version.sh [--release] <git describe>}

if [[ $describe =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)(-.+)?$ ]]; then
  major=$((10#${BASH_REMATCH[1]} + 1))
  minor=$((10#${BASH_REMATCH[2]}))
  build=$((10#${BASH_REMATCH[3]}))
  after_tag=${BASH_REMATCH[4]}
elif $release; then
  echo "not a release tag: $describe" >&2
  exit 1
else
  echo 1.0.0.0
  exit 0
fi
if $release && [[ -n $after_tag ]]; then
  echo "a release must be built from its tag exactly, not $describe" >&2
  exit 1
fi
for part in "$major" "$minor" "$build"; do
  if ((part > 65535)); then
    echo "version part $part of $describe is over 65535" >&2
    exit 1
  fi
done
echo "$major.$minor.$build.0"
