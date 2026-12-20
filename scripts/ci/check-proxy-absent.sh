#!/usr/bin/env bash
# Usage: check-proxy-absent.sh [RUNNER...] BINARY
# Treat all arguments as the command. Keep the caller's working directory.
set -uo pipefail

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

if [ "$#" -eq 0 ]; then
  printf 'Usage: check-proxy-absent.sh [RUNNER...] BINARY\n' >&2
  exit 2
fi

# Test the byte count. A shell variable would discard trailing newlines.
if ! WORK=$(mktemp -d); then
  fail 'could not create a temporary directory'
fi
trap 'rm -f -- "$WORK/stdout" "$WORK/stderr"; rmdir -- "$WORK"' EXIT

status=0
"$@" proxy > "$WORK/stdout" 2> "$WORK/stderr" || status=$?
if [ "$status" -ne 1 ]; then
  fail "proxy: expected exit 1, got $status"
fi
if [ -s "$WORK/stdout" ]; then
  fail 'proxy: expected empty stdout'
fi
if ! /usr/bin/grep -Fq -- "'proxy' requires a build with --features proxy" "$WORK/stderr"; then
  fail 'proxy: expected guard text on stderr'
fi

for shell in bash zsh fish powershell elvish; do
  if ! "$@" completions "$shell" > "$WORK/stdout"; then
    fail "$shell completions failed"
  fi
  if ! /usr/bin/grep -Fq -- pytest "$WORK/stdout"; then
    fail "$shell completions lack pytest"
  fi
  if /usr/bin/grep -Fq -- proxy "$WORK/stdout"; then
    fail "$shell completions list proxy"
  elif [ "$?" -ne 1 ]; then
    fail "could not check $shell completions for proxy"
  fi
done

printf 'PASS: proxy stays off in the binary and all five completions\n'
