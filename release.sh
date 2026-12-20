#!/usr/bin/env bash
# Cut a ptui release: bump Cargo.toml, test, commit, tag, push.
#
# Pushing the tag triggers .github/workflows/release.yml, which does everything
# else on GitHub's runners: builds Linux + macOS binaries, publishes the GitHub
# release (notes from CHANGELOG.md), updates the AUR and the Homebrew tap.
# Nothing here needs nasm, makepkg, cargo-aur, the AUR SSH key or a tap checkout.
#
# Usage: ./release.sh [--dry-run] <--patch|--minor|--major>
#   --dry-run  bump + test, then restore Cargo.toml/Cargo.lock; commits nothing
#   YES=1      skip the confirmation prompt before pushing
#
# Before running: commit a CHANGELOG.md entry starting "PTUI <new version> released".
set -euo pipefail

usage() { sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; }

DRY_RUN=false
BUMP=""
for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=true ;;
    --patch | --minor | --major) BUMP="${arg#--}" ;;
    -h | --help) usage; exit 0 ;;
    *) echo "Unknown option: $arg" >&2; usage >&2; exit 2 ;;
  esac
done
[ -n "$BUMP" ] || { usage >&2; exit 2; }

info() { printf '\033[0;32m[INFO]\033[0m %s\n' "$*"; }
fail() { printf '\033[0;31m[ERROR]\033[0m %s\n' "$*" >&2; exit 1; }

cd "$(git rev-parse --show-toplevel)"
REPO="narbs/ptui"

# Preconditions: on main, clean tree, in sync with origin.
branch="$(git rev-parse --abbrev-ref HEAD)"
[ "$branch" = "main" ] || fail "releases are cut from main (on $branch)"
if [ "$DRY_RUN" = false ]; then
  [ -z "$(git status --porcelain)" ] || fail "working tree not clean (untracked files count too)"
  git fetch -q origin main
  [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || fail "main is not in sync with origin/main"
fi

# The package version is the first top-level `version = "..."` line.
current="$(sed -nE '0,/^version = "/s/^version = "([0-9]+\.[0-9]+\.[0-9]+)"$/\1/p' Cargo.toml)"
[ -n "$current" ] || fail "could not read the version from Cargo.toml"
IFS=. read -r major minor patch <<<"$current"
case "$BUMP" in
  patch) patch=$((patch + 1)) ;;
  minor) minor=$((minor + 1)); patch=0 ;;
  major) major=$((major + 1)); minor=0; patch=0 ;;
esac
next="$major.$minor.$patch"
tag="v$next"

git rev-parse -q --verify "refs/tags/$tag" >/dev/null && fail "tag $tag already exists"
scripts/changelog-notes.sh "$next" >/dev/null \
  || fail "add a CHANGELOG.md entry starting \"PTUI $next released\" and commit it first"

info "Releasing $current -> $next"
cp Cargo.toml Cargo.toml.release-backup
cp Cargo.lock Cargo.lock.release-backup
restore() { mv Cargo.toml.release-backup Cargo.toml; mv Cargo.lock.release-backup Cargo.lock; }
trap 'restore; echo "Restored Cargo.toml/Cargo.lock." >&2' ERR

# Replace only the first top-level version line (a dependency could share the number).
sed -i -E "0,/^version = \"$current\"$/s//version = \"$next\"/" Cargo.toml
grep -q "^version = \"$next\"$" Cargo.toml || fail "version bump did not apply"

# Refreshes Cargo.lock for the new version and checks the tree before tagging.
# (Default features, so no nasm; CI builds and tests the fast-jpeg release build.)
info "Running tests..."
cargo test --quiet

if [ "$DRY_RUN" = true ]; then
  trap - ERR
  restore
  info "Dry run OK: $tag would be committed, tagged and pushed. Release notes:"
  scripts/changelog-notes.sh "$next"
  exit 0
fi
trap - ERR
rm -f Cargo.toml.release-backup Cargo.lock.release-backup

git add Cargo.toml Cargo.lock
git commit -q -m "Bump release to $tag"
git tag -a "$tag" -m "PTUI $tag"

echo
git log --oneline -1
if [ "${YES:-}" != "1" ]; then
  read -r -p "Push main and $tag (starts the release on GitHub Actions)? [y/N] " ans
  if [[ ! "$ans" =~ ^[Yy]$ ]]; then
    echo "Not pushed. To undo: git tag -d $tag && git reset --hard HEAD~1"
    exit 1
  fi
fi

git push -q origin main
git push -q origin "$tag"
info "Pushed $tag. Follow the release:"
info "  gh run watch -R $REPO \$(gh run list -R $REPO --workflow release.yml -L1 --json databaseId -q '.[0].databaseId')"
info "Takes ~25-40 min end to end (the Homebrew step waits for the tap's own CI)."
