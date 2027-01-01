#!/usr/bin/env bash
# Send one npm package of a release, if npm does not show it yet.
#
# npm can accept a version and hold it back: the version is "staged" and not
# visible. A second publish then gives E409 with the text below. That version
# is sent, so this script exits 0 and says that it is not visible yet. It does
# not prove that the version is published: run wait-npm-platform-packages.sh
# after it. Each other npm error stops the job.
set -euo pipefail

if [[ $# -ne 3 || -z $1 || -z $2 || ! -d $3 ]]; then
  echo 'Usage: publish-npm-package.sh PACKAGE VERSION DIRECTORY' >&2
  exit 1
fi
package=$1
version=$2
directory=$3

# This lookup only prevents a needless publish. If it fails, go on: npm refuses a
# second publish of a version, and the wait step checks that npm shows it.
visible=$(npm view "${package}@${version}" version 2>/dev/null || true)
if [[ $visible == "$version" ]]; then
  printf '%s@%s is already published: skip.\n' "$package" "$version"
  exit 0
fi

printf 'Publish %s@%s.\n' "$package" "$version"
status=0
output=$(npm publish "$directory" --access public 2>&1) || status=$?
printf '%s\n' "$output"
if [[ $status -eq 0 ]]; then
  exit 0
fi

if [[ $output == *'npm error code E409'* &&
      $output == *"Cannot publish over previously staged version \"${version}\""* ]]; then
  printf '%s@%s is sent, but npm does not show it yet.\n' "$package" "$version"
  exit 0
fi
exit "$status"
