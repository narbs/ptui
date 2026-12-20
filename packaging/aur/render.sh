#!/usr/bin/env bash
# Render the AUR ptui-bin package for one release into a directory:
# PKGBUILD (from the template beside this script) and .SRCINFO.
#
# Usage: packaging/aur/render.sh <version> <sha256-of-linux-asset> <outdir>
#
# Needs makepkg, so run it on Arch (the release workflow uses an archlinux
# container) and as a normal user: makepkg refuses to run as root.
set -euo pipefail

if [ $# -ne 3 ]; then
  echo "usage: $0 <version> <sha256> <outdir>" >&2
  exit 2
fi
version="${1#v}" sha="$2" out="$3"
here="$(cd "$(dirname "$0")" && pwd)"

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "error: bad version '$version'" >&2; exit 1; }
[[ "$sha" =~ ^[0-9a-f]{64}$ ]] || { echo "error: bad sha256 '$sha'" >&2; exit 1; }

mkdir -p "$out"
sed -e "s/^pkgver=.*/pkgver=$version/" \
    -e "s/^pkgrel=.*/pkgrel=1/" \
    -e "s/^sha256sums=.*/sha256sums=(\"$sha\")/" \
    "$here/PKGBUILD" > "$out/PKGBUILD"

# Fail loudly if the template drifted and a substitution silently missed.
grep -qx "pkgver=$version" "$out/PKGBUILD" || { echo "error: pkgver not set" >&2; exit 1; }
grep -qx "sha256sums=(\"$sha\")" "$out/PKGBUILD" || { echo "error: sha256sums not set" >&2; exit 1; }

(cd "$out" && makepkg --printsrcinfo > .SRCINFO)
echo "Rendered ptui-bin $version into $out"
