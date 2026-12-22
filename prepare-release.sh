#!/bin/sh
# Work out the next version from the commits since the last tag. If there is anything to release,
# update Cargo.toml, Cargo.lock and CHANGELOG.md, write the release notes to the file given as $1
# and print the new tag. Otherwise print nothing and change nothing.
set -eu
cd "$(dirname "$0")"

last="$(git describe --tags --abbrev=0 --match 'v[0-9]*')"
tag="$(git-cliff --bumped-version)"
[ "$tag" != "$last" ] || exit 0

version="${tag#v}"
sed -i "/^\[package\]$/,/^\[/ s/^version = \".*\"\$/version = \"$version\"/" Cargo.toml
sed -i "/^name = \"ma270u\"\$/{n;s/.*/version = \"$version\"/}" Cargo.lock
git-cliff --tag "$tag" --output CHANGELOG.md
git-cliff --tag "$tag" --unreleased --strip all | sed '1,/^## /d' > "$1"
echo "$tag"
