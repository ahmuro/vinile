#!/usr/bin/env bash
# Builds Vinile's RPMs on Fedora from this git checkout's committed HEAD (uncommitted changes
# aren't included). The packages land in packaging/fedora/out/RPMS/.
#
# Once, to get the tools and build dependencies:
#   sudo dnf install rpm-build cargo-rpm-macros
#   sudo dnf builddep packaging/fedora/vinile.spec
# Then:
#   packaging/fedora/build-rpm.sh                   (or with --without check: no tests)
#   sudo dnf install packaging/fedora/out/RPMS/x86_64/vinile-*.rpm
# About 22 minutes on 16 threads and 32 GB (the spec runs one job per 4 GB of memory). Not on
# Fedora: docs/development.md (Packages) builds it in a Podman container.
set -euo pipefail

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
cd "$repo"
spec=packaging/fedora/vinile.spec
out=$repo/packaging/fedora/out

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
spec_version=$(sed -n 's/^Version: *//p' "$spec")
if [ "$version" != "$spec_version" ]; then
  echo "Cargo.toml's version is $version but the spec's is $spec_version: update the spec." >&2
  exit 1
fi
commits=$(git rev-list --count HEAD)
short=$(git rev-parse --short=7 HEAD)

rm -rf "$out"
mkdir -p "$out/SOURCES"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The source, and its dependencies vendored from the committed Cargo.lock.
git archive --format=tar.gz --prefix="vinile-$short/" -o "$out/SOURCES/vinile-$short.tar.gz" HEAD
git archive HEAD | tar -x -C "$work"
(cd "$work" && cargo vendor --locked vendor > /dev/null)
tar -C "$work" -cJf "$out/SOURCES/vinile-$short-vendor.tar.xz" vendor

rpmbuild -ba "$spec" \
  --define "_topdir $out" \
  --define "commits $commits" \
  --define "shortcommit $short" \
  "$@"

echo
echo "Built:"
find "$out/RPMS" -name '*.rpm' -printf '  %p\n'
