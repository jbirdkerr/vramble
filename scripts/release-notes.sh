#!/usr/bin/env bash
# Print the CHANGELOG.md section for a version, without its heading.
# Used by .github/workflows/release.yml for the GitHub release notes.
#
#   scripts/release-notes.sh 0.2.1
#
# Exits 1 if the section is missing or empty, so a release can't go out
# without notes.
set -euo pipefail

version="${1:?usage: scripts/release-notes.sh VERSION}"
changelog="$(dirname "$0")/../CHANGELOG.md"

notes="$(awk -v v="$version" '
  index($0, "## [" v "]") == 1 { on = 1; next }
  on && /^## \[/ { exit }
  on && /^\[[^]]+\]: / { exit }
  on { print }
' "$changelog" | sed -e '/./,$!d')"

if [ -z "${notes//[[:space:]]/}" ]; then
  echo "error: CHANGELOG.md has no notes for $version; add a '## [$version] - YYYY-MM-DD' section" >&2
  exit 1
fi
printf '%s\n' "$notes"
