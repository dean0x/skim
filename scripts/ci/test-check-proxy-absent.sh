#!/usr/bin/env bash
# Test the absence check with a stub. No skim build is necessary.
set -uo pipefail

CHECK="$(dirname "$0")/check-proxy-absent.sh"
WORK=$(mktemp -d) || exit 1
STUB="$WORK/skim stub"
trap 'rm -f -- "$STUB" "$WORK/mktemp"; rmdir -- "$WORK"' EXIT

cat > "$STUB" <<'EOF' || exit 1
#!/usr/bin/env bash
case "${1-}:${2-}" in
  proxy:)
    if [ "$STUB_MODE" = wrong-message ]; then
      printf '%s\n' "Unknown command: proxy" >&2
    else
      printf '%s\n' "Error: 'proxy' requires a build with --features proxy" >&2
    fi
    case "$STUB_MODE" in
      proxy-success) exit 0 ;;
      proxy-usage) exit 2 ;;
      proxy-stdout) printf '%s\n' 'unexpected output' ;;
      proxy-blank-line) printf '\n' ;;
    esac
    exit 1
    ;;
  completions:bash|completions:zsh|completions:fish|completions:powershell|completions:elvish)
    if [ "$STUB_MODE" != "missing-$2" ]; then
      printf '%s\n' pytest
    fi
    if [ "$STUB_MODE" = "listed-$2" ]; then
      printf '%s\n' 'someproxystub'
    fi
    if [ "$STUB_MODE" = "failed-$2" ]; then
      exit 2
    fi
    exit 0
    ;;
  *) exit 99 ;;
esac
EOF
# A bad TMPDIR can select a fallback directory. Fail mktemp itself instead.
printf '#!/usr/bin/env bash\nexit 1\n' > "$WORK/mktemp" || exit 1
chmod +x "$STUB" "$WORK/mktemp" || exit 1

passed=0
failed=0
expect() {
  local name="$1" expected_status="$2" expected_text="$3" mode="$4" out status=0
  shift 4
  out=$(STUB_MODE="$mode" bash "$CHECK" "$@" 2>&1) || status=$?
  if [ "$status" -eq "$expected_status" ] && [[ "$out" == *"$expected_text"* ]]; then
    printf 'PASS: %s\n' "$name"
    passed=$((passed + 1))
  else
    printf 'FAIL: %s (expected exit %s, got %s)\n%s\n' "$name" "$expected_status" "$status" "$out"
    failed=$((failed + 1))
  fi
}

expect 'no command exits 2' 2 'Usage:' good
expect 'a correct stub passes' 0 'PASS: proxy stays off' good "$STUB"
expect 'a runner prefix passes' 0 'PASS: proxy stays off' good env "$STUB"
PATH="$WORK:$PATH" expect 'mktemp failure stops the check' 1 'could not create a temporary directory' good "$STUB"
expect 'a missing binary fails' 1 'proxy: expected exit 1, got 127' good "$WORK/missing"
expect 'proxy exit 0 fails' 1 'proxy: expected exit 1, got 0' proxy-success "$STUB"
expect 'proxy exit 2 fails' 1 'proxy: expected exit 1, got 2' proxy-usage "$STUB"
expect 'the wrong guard text fails' 1 'proxy: expected guard text on stderr' wrong-message "$STUB"
expect 'text on stdout fails' 1 'proxy: expected empty stdout' proxy-stdout "$STUB"
expect 'one newline on stdout fails' 1 'proxy: expected empty stdout' proxy-blank-line "$STUB"
for shell in bash zsh fish powershell elvish; do
  expect "proxy in $shell completions fails" 1 "$shell completions list proxy" "listed-$shell" "$STUB"
done
expect 'completions without pytest fail' 1 'zsh completions lack pytest' missing-zsh "$STUB"
expect 'completions with a non-zero exit fail' 1 'fish completions failed' failed-fish "$STUB"

printf 'Passed: %s, failed: %s\n' "$passed" "$failed"
[ "$failed" -eq 0 ]
