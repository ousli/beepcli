#!/bin/sh
# Print the notes of one version from CHANGELOG.md (the lines under "## VERSION").
# Usage: scripts/release-notes.sh 0.1.0
set -eu

awk -v version="$1" '
  /^## / { if (found) exit; found = ($2 == version) ; next }
  found
' CHANGELOG.md | sed -e '/./,$!d'
