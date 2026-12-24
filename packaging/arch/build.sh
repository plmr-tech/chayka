#!/bin/bash
# Builds the package from the working tree. Run on Arch Linux as a normal user.
# Usage: packaging/arch/build.sh [output folder] [makepkg options]
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
out=$(mkdir -p "${1:-$root/dist}" && cd "${1:-$root/dist}" && pwd)
shift || true
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
version=$(sed -n 's/^pkgver=//p' "$root/packaging/arch/PKGBUILD")
cp "$root/packaging/arch/PKGBUILD" "$work/"
tar -C "$root" --exclude=./target --exclude=./dist --exclude=./vendor --exclude=./.git --exclude=./app/gen \
  --transform "s,^\.,chayka-$version," -czf "$work/chayka-$version.tar.gz" .
cd "$work"
PKGDEST="$out" makepkg --cleanbuild "$@"
