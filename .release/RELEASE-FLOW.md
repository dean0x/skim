---
format_version: 1
project_type: rust
version_strategy: manual
tag_format: "v{version}"
created: 2026-05-13T00:00:00Z
last_updated: 2026-05-13T00:00:00Z
---

## Packages

Single workspace with seven published crates. All carry the same version. Publish order matters (each crate after the crates it depends on):

| Crate | Version File | Publish Target |
|-------|-------------|----------------|
| rskim-core | `crates/rskim-core/Cargo.toml` | crates.io |
| rskim-contract | `crates/rskim-contract/Cargo.toml` | crates.io |
| rskim-llm | `crates/rskim-llm/Cargo.toml` | crates.io |
| rskim-tokens | `crates/rskim-tokens/Cargo.toml` (package version + rskim-core dev-dependency version) | crates.io |
| rskim-compress | `crates/rskim-compress/Cargo.toml` (package version + rskim-contract, rskim-llm dependency versions) | crates.io |
| rskim-proxy | `crates/rskim-proxy/Cargo.toml` (package version + rskim-contract, rskim-llm dependency versions) | crates.io |
| rskim | `crates/rskim/Cargo.toml` (package version + every rskim-* dependency version) | crates.io + npm |

## Pre-release Checks

1. Working directory clean (`git status --porcelain`)
2. On a release branch (`release/v{version}`)
3. Tag does not already exist
4. `cargo fmt -- --check`
5. `cargo clippy -- -D warnings`
6. `cargo test --all-features`

## Changelog

Format: keep-a-changelog
Unreleased section: `## [Unreleased]`
Release section: `## [{version}] - {YYYY-MM-DD}`
Top part: the text between the release section heading and its first `###` heading. `release.yml` puts it at the start of the GitHub release text (`scripts/ci/release-notes.sh`). Name there each change that can surprise a user, and each step after the upgrade. A version without a release section stops the release before the first publish.

## Build & Test

- build_tool: cargo
- test_tool: cargo
- release_prep_script: `./scripts/release-prep.sh {version}`

## Publish

- Method: CI-driven (triggered by tag push)
- Pipeline: `.github/workflows/release.yml`
- Sequence: test -> build (7 targets) -> GitHub Release -> crates.io (rskim-core, rskim-contract, rskim-llm, rskim-tokens, rskim-compress, rskim-proxy, rskim) -> npm (7 platform pkgs + main) -> Homebrew tap dispatch
- npm auth: trusted publishing (OIDC) from `release.yml`, with no npm token secret. Each of the 8 npm packages needs a trusted publisher for `dean0x/skim` and `release.yml` with `npm publish` allowed. The `check-npm-publishing` job does the OIDC token exchange for each package before any publish (`scripts/ci/check-release-credentials.sh`).
- npm can accept a version and hold it back: npm then shows HTTP 404 for it, and a second publish gives `E409 … previously staged version`. The `publish-npm` job counts such a package as sent and waits up to 60 minutes until npm shows it. The main package is sent only after npm shows all 7 platform packages. If the wait ends without success, run the failed job again later (`gh run rerun <run-id> --failed`): it goes on from the packages that npm shows. If npm still does not show the version, release a new version.
- One-time cleanup after the first release that publishes with trusted publishing (owner login with 2FA):
  1. On each of the 8 packages, set Settings → Publishing access to "Require two-factor authentication and disallow tokens". Trusted publishing still works.
  2. Revoke the old granular npm token on npmjs.com.
  3. Delete the `NPM_TOKEN` repository secret. No workflow uses it.

## Version Bump

Automated by `release-prep.sh`:
- Checks first (before pre-flight, before any edit) that each published crate and each versioned `rskim-*` dependency is at the current version
- The 7 published `Cargo.toml` files — package version
- Every tracked `Cargo.toml` — versioned `rskim-*` dependency lines
- Checks after the bump that no old version string is left
- `cargo check` to update `Cargo.lock`

## Release Branch Workflow

1. Create branch: `git checkout -b release/v{version} main`
2. Run `./scripts/release-prep.sh {version}` (pre-flight + version bumps + doc sync)
3. Write CHANGELOG entry manually
4. Update the knowledge file table in CLAUDE.md if this release adds an area
5. Commit: `release: v{version} — {summary}`
6. Push branch, open PR to main

   **6a. Rivals report.** Run `gh workflow run rivals.yml --ref release/v{version}`.
   Wait for the run on the release ref to complete.
   If a later dispatch supersedes the run, wait for its successor on the same ref.
   Before you create the tag, record the URL and conclusion of the completed run in the release PR.
   Record a failure as a failure.
   The report is INFO only. Do not require a successful report for release or tag creation.
   Do not copy report text to the public release notes.

7. After merge: `git tag v{version}` on main, `git push origin main --tags`

## Post-release Verification

1. `cargo install rskim` — shows new version
2. `npx rskim --version` — shows new version
3. GitHub Release page — 7 binary assets attached, and the text starts with the top part of the changelog
4. `brew update && brew trust --formula dean0x/tap/skim && brew info dean0x/tap/skim` — formula updated (PF-001). Homebrew 7 loads the formula only after the trust step. An older Homebrew has no `brew trust` command, so omit it there.

## Post-release Cleanup

- Delete release branch: `git branch -d release/v{version}`
- Rebuild local dev binary: `cargo build --release`
