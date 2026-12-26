#!/usr/bin/env bash
# Publish the packages in DIST as a GitHub release, for the Release workflow. Needs gh with
# GH_TOKEN and GH_REPO, and the history with its tags (actions/checkout with fetch-depth: 0).
#
#   scripts/release-publish.sh TAG SHA LABEL DIST
#
# TAG nightly replaces the nightly pre-release and its tag with one of SHA, never marked
# Latest. TAG vX.Y.Z publishes that tag as a regular release, or replaces its files when it is
# there already. LABEL is the version in the packages' file names.
set -euo pipefail
tag=$1
sha=$2
label=$3
dist=$4
repo=${GH_REPO:?GH_REPO is not set}
commit_url="${GITHUB_SERVER_URL:-https://github.com}/$repo/commit/$sha"

files=(
  "$dist/gvwin-$label-x86_64.AppImage"
  "$dist/gvwin-$label-macos-universal.tar.gz"
  "$dist/gvwin-$label-windows-x86_64.exe"
  "$dist/gvwin-$label-bm-x86_64-uefi.zip"
)
# before the old nightly goes: every package is there
ls -l "${files[@]}"

# the backticks are Markdown, not command substitution
# shellcheck disable=SC2016
packages=$(printf '## Packages\n\n- Linux x86_64: `gvwin-%s-x86_64.AppImage`\n- macOS (Apple silicon and Intel): `gvwin-%s-macos-universal.tar.gz`\n- Windows x86_64: `gvwin-%s-windows-x86_64.exe`\n- Bare-metal (x86_64 UEFI PC): `gvwin-%s-bm-x86_64-uefi.zip` (see its README.txt)' "$label" "$label" "$label" "$label")

# The commits of a range, newest first, at most $2 of them.
changelog() {
  local lines count
  count=$(git rev-list --no-merges --count "$1")
  lines=$(git log --no-merges --format='- %s (%h)' -n "$2" "$1")
  printf '%s\n' "${lines:-- (none)}"
  if [ "$count" -gt "$2" ]; then echo "- and $((count - $2)) earlier commits"; fi
}

if [ "$tag" = nightly ]; then
  short=$(git rev-parse --short=7 "$sha")
  previous=$(git rev-parse --verify --quiet 'refs/tags/nightly^{commit}' || true)
  notes=$(printf 'Built from commit [%s](%s) on main.\n\n%s\n\n## Changes since the previous nightly\n\n%s\n' \
    "$short" "$commit_url" "$packages" "$(changelog "${previous:+$previous..}$sha" 100)")
  if gh release view nightly >/dev/null 2>&1; then
    gh release delete nightly --yes --cleanup-tag
  elif gh api "repos/$repo/git/ref/tags/nightly" >/dev/null 2>&1; then
    gh api -X DELETE "repos/$repo/git/refs/tags/nightly"
  fi
  gh release create nightly "${files[@]}" --target "$sha" --prerelease --latest=false \
    --title "nightly ($short)" --notes "$notes"
elif gh release view "$tag" >/dev/null 2>&1; then
  # a re-run: replace the files
  gh release upload "$tag" "${files[@]}" --clobber
else
  previous=$(git describe --tags --abbrev=0 --match 'v[0-9]*.[0-9]*.[0-9]*' "$sha^" 2>/dev/null || true)
  notes=$(printf '%s\n\n## Changes since %s\n\n%s\n' "$packages" "${previous:-the beginning}" "$(changelog "${previous:+$previous..}$sha" 100)")
  gh release create "$tag" "${files[@]}" --verify-tag --title "GVWin Port $label" --notes "$notes"
fi
