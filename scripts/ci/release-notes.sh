#!/usr/bin/env bash
# Print the top part of one version in CHANGELOG.md: the text between the
# version heading and its first `###` heading. The release workflow puts it at
# the start of the GitHub release text.
#
# Usage: release-notes.sh VERSION [CHANGELOG]
#
# A version with no top part gives no output and exit code 0. A version with no
# section in the changelog is an error, so a release stops before it publishes.
set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ] || [ -z "$1" ]; then
  echo "Usage: $0 VERSION [CHANGELOG]" >&2
  exit 2
fi

VERSION="$1"
CHANGELOG="${2:-$(dirname "$0")/../../CHANGELOG.md}"

# `index` compares plain text, so a dot in the version matches only a dot.
# The blank lines at the start and at the end are left out.
awk -v heading="## [$VERSION]" '
  !found { if (index($0, heading) == 1) found = 1; next }
  /^##/ { exit }
  /^[[:space:]]*$/ { blank++; next }
  {
    if (started) while (blank > 0) { print ""; blank-- }
    blank = 0
    started = 1
    print
  }
  END { exit !found }
' "$CHANGELOG" || {
  echo "::error::$CHANGELOG has no section '## [$VERSION]'" >&2
  exit 1
}
