#!/usr/bin/env bash
# Print the CHANGELOG.md entry for one version: from its "PTUI <version> released"
# line up to the next date heading (a line underlined with -----), trimmed.
# Exits 1 if there is no entry for that version.
#
# Used by release.sh (to refuse a release without an entry) and by the release
# workflow (as the GitHub release notes).
#
# Usage: scripts/changelog-notes.sh <version> [CHANGELOG.md]
set -euo pipefail

version="${1#v}"
file="${2:-CHANGELOG.md}"

awk -v ver="$version" '
  { line[NR] = $0 }
  END {
    for (i = 1; i <= NR; i++) if (index(line[i], "PTUI " ver " released") == 1) { start = i; break }
    if (!start) exit 1
    end = NR
    # Stop before the next date heading: a line whose following line is all dashes.
    for (i = start + 1; i < NR; i++) if (line[i + 1] ~ /^-+$/ && line[i] != "") { end = i - 1; break }
    while (end > start && line[end] ~ /^[[:space:]]*$/) end--
    for (i = start; i <= end; i++) print line[i]
  }
' "$file" || { echo "error: no \"PTUI $version released\" entry in $file" >&2; exit 1; }
