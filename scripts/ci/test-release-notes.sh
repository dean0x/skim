#!/usr/bin/env bash
# Test release-notes.sh with a small changelog, and with the real one.
set -uo pipefail

NOTES="$(dirname "$0")/release-notes.sh"
WORK=$(mktemp -d) || exit 1
trap 'rm -f -- "$WORK/CHANGELOG.md"; rmdir -- "$WORK"' EXIT

cat > "$WORK/CHANGELOG.md" <<'TEXT' || exit 1
# Changelog

## [Unreleased]

## [2.10.0] - 2026-03-03

One sentence with `code` and $HOME.

**Read this:**

- A point.
  Its second line.

### Changed

- Not in the release text.

## [2.1.0] - 2026-02-02

### Fixed

- Only a list.

## [2.0.0] - 2026-01-01

The last version.
TEXT

passed=0
failed=0
expect() {
  local name="$1" expected_status="$2" expected="$3" out status=0
  shift 3
  out=$(bash "$NOTES" "$@" 2>/dev/null) || status=$?
  if [ "$status" -eq "$expected_status" ] && [ "$out" = "$expected" ]; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    printf 'FAIL %s: exit %s, output:\n%s\n' "$name" "$status" "$out"
  fi
}

TOP='One sentence with `code` and $HOME.

**Read this:**

- A point.
  Its second line.'

expect "the top part only" 0 "$TOP" 2.10.0 "$WORK/CHANGELOG.md"
expect "a section with no top part" 0 "" 2.1.0 "$WORK/CHANGELOG.md"
expect "the last section" 0 "The last version." 2.0.0 "$WORK/CHANGELOG.md"
expect "no section" 1 "" 9.9.9 "$WORK/CHANGELOG.md"
expect "a part of a version" 1 "" 2.1 "$WORK/CHANGELOG.md"
expect "a dot is only a dot" 1 "" 2x10.0 "$WORK/CHANGELOG.md"
expect "no changelog" 1 "" 2.0.0 "$WORK/absent.md"
expect "no version" 2 "" ""

# The real changelog of the version in this checkout.
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$(dirname "$0")/../../crates/rskim/Cargo.toml" | head -n 1)
if bash "$NOTES" "$version" >/dev/null; then
  passed=$((passed + 1))
else
  failed=$((failed + 1))
  echo "FAIL the changelog has no section for version '$version'"
fi

echo "$passed passed, $failed failed"
[ "$failed" -eq 0 ]
