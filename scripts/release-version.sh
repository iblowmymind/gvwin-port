#!/usr/bin/env bash
# Name a release, for the Release workflow. Prints sha=, tag=, label= and version= lines for
# $GITHUB_OUTPUT: the tag to publish (empty: publish nothing), the version in the packages'
# file names and the version the programs show.
#
#   scripts/release-version.sh EVENT REF_TYPE REF_NAME SHA
#
# EVENT is workflow_run (a passing CI run on main: the nightly), push (of a tag) or
# workflow_dispatch. A tag must be v and the version in Cargo.toml. Off a tag,
# workflow_dispatch builds a nightly's packages and publishes nothing.
set -euo pipefail
cd "$(dirname "$0")/.."
event=$1
ref_type=$2
ref=$3
sha=$4
version=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "gvwin"))')
echo "sha=$sha"
if [ "$event" != workflow_run ] && [ "$ref_type" = tag ]; then
  if [ "$ref" != "v$version" ]; then
    echo "::error::tag $ref does not match the version in Cargo.toml ($version): tag v$version or change Cargo.toml" >&2
    exit 1
  fi
  echo "tag $ref matches Cargo.toml" >&2
  echo "tag=$ref"
  echo "label=$version"
  echo "version=$version"
else
  short=$(git rev-parse --short=7 "$sha")
  if [ "$event" = workflow_run ]; then
    echo "tag=nightly"
  else
    echo "not a tag: building $short without publishing" >&2
    echo "tag="
  fi
  echo "label=nightly-$short"
  echo "version=nightly.$short"
fi
