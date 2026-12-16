#!/usr/bin/env bash
# Builds Vinile's RPMs on Fedora from the latest commit on GitHub. This script is all it takes:
# the spec comes with the sources, from the same commit. The packages land in vinile-rpm/RPMS/
# in the current folder.
#
# Once, to get the tools and build dependencies:
#   sudo dnf install rpm-build cargo-rpm-macros git-core
#   curl -LO https://raw.githubusercontent.com/ahmuro/vinile/main/packaging/fedora/vinile.spec
#   sudo dnf builddep vinile.spec
# Then, in any folder:
#   curl -LO https://raw.githubusercontent.com/ahmuro/vinile/main/packaging/fedora/build-rpm.sh
#   bash build-rpm.sh                       (or with --without check: no tests)
#   sudo dnf install vinile-rpm/RPMS/x86_64/vinile-[0-9]*.rpm vinile-rpm/RPMS/x86_64/vinile-gpu-[0-9]*.rpm
# About 22 minutes on 16 threads and 32 GB (the spec runs one job per 4 GB of memory). Not on
# Fedora: docs/development.md (Packages) builds it in a Podman container.
#
# VINILE_REF picks a branch, tag or commit (default: main). To try commits that aren't on
# GitHub yet: VINILE_GIT=/path/to/clone (it builds the clone's main, as committed).
set -euo pipefail

git_url=${VINILE_GIT:-https://github.com/ahmuro/vinile.git}
ref=${VINILE_REF:-main}
out=$PWD/vinile-rpm

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
src=$work/vinile

git clone --quiet "$git_url" "$src"
cd "$src"
commit=$(git rev-parse --verify --quiet "origin/$ref^{commit}" || git rev-parse --verify "$ref^{commit}")
git checkout --quiet --detach "$commit"
spec=$src/packaging/fedora/vinile.spec

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
spec_version=$(sed -n 's/^Version: *//p' "$spec")
if [ "$version" != "$spec_version" ]; then
  echo "Cargo.toml's version is $version but the spec's is $spec_version: update the spec." >&2
  exit 1
fi
commits=$(git rev-list --count "$commit")
short=${commit:0:7}
echo "Building $commit ($commits commits) from $git_url"

# rpmbuild's folders from an earlier run; nothing else in vinile-rpm/ is touched.
rm -rf "$out"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
mkdir -p "$out/SOURCES"

# The source as GitHub serves it for this commit (vinile-<commit>/), and its dependencies
# vendored from the committed Cargo.lock.
git archive --format=tar.gz --prefix="vinile-$commit/" -o "$out/SOURCES/vinile-$short.tar.gz" "$commit"
cargo vendor --locked vendor > /dev/null
tar -cJf "$out/SOURCES/vinile-$short-vendor.tar.xz" vendor

rpmbuild -ba "$spec" \
  --define "_topdir $out" \
  --define "commit $commit" \
  --define "commits $commits" \
  "$@"

echo
echo "Built:"
find "$out/RPMS" "$out/SRPMS" -name '*.rpm' -printf '  %p\n'
