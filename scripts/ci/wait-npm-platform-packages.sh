#!/usr/bin/env bash
# Wait until npm shows one version of the seven platform packages. With the
# argument `rskim`, wait for the main package in place of them.
set -euo pipefail

version=${1:-}
checks=${2:-}
interval=${3:-}
version_pattern='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'
if [[ $# -lt 3 || $# -gt 4 || ${4-rskim} != rskim || ! $version =~ $version_pattern ||
      ! $checks =~ ^([1-9]|[1-9][0-9]|1[01][0-9]|120)$ || ! $interval =~ ^([0-9]|[12][0-9]|30)$ ]]; then
  echo 'Usage: wait-npm-platform-packages.sh VERSION CHECKS(1-120) INTERVAL(0-30) [rskim]' >&2
  exit 1
fi

package_list=${NPM_PLATFORM_PACKAGES:-}
package_list_pattern='^cli-[a-z0-9-]+([[:blank:]]+cli-[a-z0-9-]+){6}$'
if [[ ! $package_list =~ $package_list_pattern ]]; then
  echo 'Set NPM_PLATFORM_PACKAGES to a list of seven platform packages.' >&2
  exit 1
fi
IFS=$' \t' read -r -a packages <<< "$package_list"
seen=' '
for package in "${packages[@]}"; do
  if [[ $seen == *" $package "* ]]; then
    printf 'Duplicate npm platform package: %s.\n' "$package" >&2
    exit 1
  fi
  seen+="$package "
done
packages=("${packages[@]/#/@rskim/}")
if [[ $# -eq 4 ]]; then
  packages=(rskim)
fi

for ((check = 1; check <= checks; check++)); do
  start=$SECONDS
  missing=()
  for package in "${packages[@]}"; do
    # Allow at most 28 seconds for the seven requests in each check.
    if code=$(curl --disable --silent --show-error --max-time 4 --output /dev/null \
        --write-out '%{http_code}' "https://registry.npmjs.org/${package/\//%2f}/${version}") &&
        [[ $code == 200 ]]; then
      continue
    fi
    missing+=("${package}@${version}")
  done

  if [[ ${#missing[@]} -eq 0 ]]; then
    printf 'npm shows all packages at %s: %s.\n' "$version" "${packages[*]}"
    exit 0
  fi

  if ((check < checks)); then
    printf 'Check %s/%s: npm does not show yet: %s.\n' "$check" "$checks" "${missing[*]}"
    # Measure the interval from the start of the check.
    wait_seconds=$((interval - (SECONDS - start)))
    if ((wait_seconds > 0)); then
      sleep "$wait_seconds"
    fi
  fi
done

printf 'npm registry did not return HTTP 200 for %s.\n' "${missing[@]}" >&2
cat >&2 <<'HELP'
npm can hold back a version that it accepted. Do one of these:
- Run the failed job again later. It goes on from the packages that npm shows.
- If npm still does not show the version, release a new version.
HELP
exit 1
