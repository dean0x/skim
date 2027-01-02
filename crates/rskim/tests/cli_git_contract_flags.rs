//! ADR-022 — the machine-contract passthrough gate, end to end.
//!
//! `cmd/git/mod.rs::MACHINE_CONTRACT_FLAGS` names a closed set of flags whose
//! presence makes the invocation's output a machine contract: git's own bytes
//! are served raw, unconditionally, ahead of and independent of the ADR-001
//! net-savings verdict.  The gate's unit tests (in that module) pin the
//! *predicate*; this file pins the *contract* — that the bytes a caller
//! receives from `skim git <subcmd> <contract flag>` are byte-for-byte the
//! bytes real git would have written.
//!
//! # Why byte-identity, and not "contains the important parts"
//!
//! These formats exist for programs.  A test asserting that the render still
//! *mentions* a filename passes on a reflowed column layout, a substituted
//! separator, or a `\n` appended after a NUL terminator — every one of which
//! breaks the caller that splits on it, silently, at exit 0.  Measured at
//! `c2b4378`, all of those happened: `git log --stat -n 3` served 374 B against
//! 32 733 B of raw git with zero bytes on stderr; `--stat` / `--shortstat` /
//! `--numstat` / `--name-only` / `--name-status` all served the *same* 374 B,
//! i.e. the flag swallowed without a trace; `--graph` served `log no commits`
//! for a three-commit range; and `--porcelain -z` served 14 B where git writes
//! 13.
//!
//! # Measurement discipline (PF-026)
//!
//! The control is pinned as hard as the subject.  Both sides run through
//! [`HERMETIC_GIT_ENV`], because `skim git …` spawns git as a child and that
//! child inherits skim's environment: pinning one side only would compare two
//! git invocations made under different configurations, which is a worse
//! failure than leaving both unpinned.  `SKIM_PASSTHROUGH` and `SKIM_DEBUG` are
//! removed from the subject — the escape hatch would make every assertion here
//! vacuously true.
//!
//! # PF-027 / PF-031
//!
//! No constant or fixture size here may be adjusted to make an assertion pass.
//! [`assert_gate_is_observable`] carries the one sizing precondition this file
//! has, and fails loud with its own reason when it stops holding.  Nothing
//! reads this repository's history or pins a SHA: every assertion runs against
//! a temp repo whose commits the fixture constructs (PF-031 rule (d)).

mod common;

// ============================================================================
// Hermetic fixture
// ============================================================================

/// Git's config search path, pinned to nothing (PF-009).
///
/// Repo-local `git config` writes cannot make a fixture hermetic on their own:
/// `git init` and every later git invocation still read `~/.gitconfig` and
/// `/etc/gitconfig`, and this file asserts on exact bytes.  `format.pretty`
/// alone would rewrite every `git log` line; `status.short`, `diff.noprefix`,
/// `diff.context` and `color.ui = always` each move bytes too.
///
/// `/dev/null` is a readable, empty config file, which is what makes it a valid
/// value for the two path variables rather than merely an absent one.
///
/// `NO_COLOR` is listed because `common::skim()` sets it on the subject; the
/// control must see the same value or the two environments differ.
const HERMETIC_GIT_ENV: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"), // ~/.gitconfig
    ("GIT_CONFIG_SYSTEM", "/dev/null"), // /etc/gitconfig
    ("GIT_CONFIG_NOSYSTEM", "1"),       // belt-and-braces for older git
    ("NO_COLOR", "1"),
];

/// Env vars stripped because they do what a pinned config setting would do.
const HERMETIC_GIT_REMOVED: &[&str] = &["GIT_EXTERNAL_DIFF", "GIT_DIFF_OPTS", "GIT_PAGER"];

/// A `git` command that cannot see the developer's configuration.
///
/// Every git invocation in this file — fixture setup AND the raw control —
/// routes through here.  An unpinned control is worse than an unpinned
/// subject: it is the baseline the assertions are measured against (PF-026).
fn hermetic_git() -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    for (var, value) in HERMETIC_GIT_ENV {
        cmd.env(var, value);
    }
    for var in HERMETIC_GIT_REMOVED {
        cmd.env_remove(var);
    }
    cmd
}

/// Run a git command in `dir`, asserting success with a step-labelled panic.
///
/// A setup regression must report itself as a setup failure rather than
/// surfacing later as a confusing product-output mismatch (PF-009).
fn git_in(dir: &std::path::Path, args: &[&str]) {
    let step = args.join(" ");
    let out = hermetic_git()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("hermetic setup: `git {step}` spawn failed: {e}"));
    assert!(
        out.status.success(),
        "hermetic setup: `git {step}` failed;\nstderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The three commit subjects.
///
/// Deliberately long: `parse_log`'s render is one line per commit, so a short
/// subject shrinks the compressed side and narrows the margin
/// [`assert_gate_is_observable`] depends on.
const SUBJECTS: [&str; 3] = [
    "feat(fixture): seed the contract-flag repository with eight tracked files",
    "refactor(fixture): rewrite every tracked file so each stat block is wide",
    "fix(fixture): rewrite every tracked file once more, for the third commit",
];

/// Files present in every commit, so each commit's stat block names eight paths
/// rather than one.
const TRACKED: [&str; 8] = [
    "src/alpha.rs",
    "src/beta.rs",
    "src/gamma.rs",
    "src/delta.rs",
    "src/epsilon.rs",
    "src/zeta.rs",
    "src/clean.rs",
    "src/dirty.rs",
];

/// Lines written per tracked file per commit.  Every line changes in every
/// commit, so each stat block carries both an insertion and a deletion count.
const LINES_PER_FILE: usize = 12;

/// A fixed epoch so the `Date:` line `git log` renders is identical on every
/// machine and in every timezone.  1 600 000 000 is 2020-09-13.
const BASE_EPOCH: u64 = 1_600_000_000;

/// A hermetic repo with three commits over eight tracked files, plus a dirty
/// working tree: `src/dirty.rs` modified and `untracked.txt` present.
///
/// - three commits, so `--graph` and `-n 3` have something to show;
/// - eight files rewritten per commit, so each `--stat` block is wide enough
///   for [`assert_gate_is_observable`]'s precondition to hold;
/// - `src/clean.rs` tracked and untouched, so `git diff --quiet -- src/clean.rs`
///   is the `#576` no-differences case (exit 0, no output);
/// - `src/dirty.rs` modified, so `git diff --quiet` is the with-differences
///   case (exit 1, no output) and `git status --porcelain` is non-empty.
fn contract_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).expect("create src dir");

    // PF-009: `-b main` pins the initial branch from creation rather than
    // inheriting the host's `init.defaultBranch`.
    git_in(dir.path(), &["init", "-b", "main", repo.to_str().unwrap()]);
    git_in(&repo, &["config", "user.email", "test@t.invalid"]);
    git_in(&repo, &["config", "user.name", "Test"]);
    git_in(&repo, &["config", "commit.gpgsign", "false"]);
    git_in(&repo, &["config", "core.autocrlf", "false"]);
    git_in(&repo, &["config", "diff.algorithm", "myers"]);

    for (i, &subject) in SUBJECTS.iter().enumerate() {
        for path in TRACKED {
            let body: String = (0..LINES_PER_FILE)
                .map(|line| format!("// commit {i} line {line} of {path}\n"))
                .collect();
            std::fs::write(repo.join(path), body).expect("write tracked file");
        }
        git_in(&repo, &["add", "-A"]);

        let ts = (BASE_EPOCH + (i as u64) * 86_400).to_string();
        let out = hermetic_git()
            .args(["commit", "--no-verify", "-m", subject])
            .env("GIT_AUTHOR_DATE", &ts)
            .env("GIT_COMMITTER_DATE", &ts)
            .current_dir(&repo)
            .output()
            .expect("git commit must run");
        assert!(
            out.status.success(),
            "hermetic setup: commit '{subject}' failed;\nstderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Dirty the working tree: one tracked modification, one untracked file.
    std::fs::write(repo.join("src/dirty.rs"), "// modified, not committed\n")
        .expect("modify dirty.rs");
    std::fs::write(repo.join("untracked.txt"), "untracked\n").expect("write untracked.txt");

    (dir, repo)
}

// ============================================================================
// Control and subject
// ============================================================================

/// What the reader would have got without skim at all.
fn raw_git(repo: &std::path::Path, args: &[&str]) -> std::process::Output {
    hermetic_git()
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap_or_else(|e| panic!("raw control `git {}` failed to spawn: {e}", args.join(" ")))
}

/// What `skim git …` actually serves for the same argv.
fn served(repo: &std::path::Path, args: &[&str]) -> std::process::Output {
    skim_git(repo, args)
        .output()
        .unwrap_or_else(|e| panic!("subject `skim git {}` failed to spawn: {e}", args.join(" ")))
}

fn skim_git(repo: &std::path::Path, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = common::skim();
    // PF-026: the escape hatch would make every assertion below vacuous.
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd.env_remove("SKIM_DEBUG");
    // `skim git …` spawns git, and the child inherits this environment.
    for (var, value) in HERMETIC_GIT_ENV {
        cmd.env(var, value);
    }
    for var in HERMETIC_GIT_REMOVED {
        cmd.env_remove(var);
    }
    let mut argv: Vec<&str> = vec!["git"];
    argv.extend_from_slice(args);
    cmd.current_dir(repo).args(argv);
    cmd
}

/// Escape a byte string for a failure message without losing non-UTF-8 bytes.
fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).escape_debug().to_string()
}

/// Assert `skim git <args>` delivers git's own stdout bytes and exit status.
///
/// Returns the raw stdout so the caller can make further, format-specific
/// assertions about what those bytes contain.
fn assert_byte_identical(repo: &std::path::Path, args: &[&str]) -> Vec<u8> {
    let label = args.join(" ");
    let raw = raw_git(repo, args);
    let skim = served(repo, args);

    assert_eq!(
        skim.stdout,
        raw.stdout,
        "`git {label}` is a machine contract, so skim must deliver git's own \
         stdout bytes.\n  raw  ({} B): {}\n  skim ({} B): {}",
        raw.stdout.len(),
        show(&raw.stdout),
        skim.stdout.len(),
        show(&skim.stdout),
    );
    assert_eq!(
        skim.status.code(),
        raw.status.code(),
        "`git {label}`: exit status must match the raw tool's"
    );
    // Both descriptors, not just fd 1.  A gated invocation is a *lossless*
    // passthrough, so every skim notice on this path is ADR-011 class-2 and
    // therefore `SKIM_DEBUG`-gated — zero bytes by default.  Anything skim adds
    // here is context tax at best, and for `--quiet` it is the defect itself
    // (`#576`).  Comparing against raw rather than asserting emptiness keeps a
    // genuine git warning forwarded.
    assert_eq!(
        String::from_utf8_lossy(&skim.stderr),
        String::from_utf8_lossy(&raw.stderr),
        "`git {label}`: a lossless passthrough must not add or drop stderr bytes"
    );
    raw.stdout
}

/// Raw-output floor above which a `git log` byte-identity assertion is evidence
/// about the **gate** rather than about the ADR-001 guard.
///
/// A byte-identity assertion also passes on an *unfixed* binary whenever the
/// net-savings guard elects raw on its own — which it does exactly when skim's
/// parsed render is the *larger* of the two.  So the assertion discriminates
/// only while raw is bigger than that render.
///
/// Measured against the unfixed binary on this exact fixture: `parse_log`'s
/// render is **324 B** for every one of `--stat` / `--shortstat` / `--numstat`
/// / `--name-only` / `--name-status` (all five byte-identical to each other —
/// the flag swallowed), and **15 B** for `--graph`.  Raw runs from 622 B
/// (`--graph`) to 1 738 B (`--stat`).  400 B is 324 rounded up: every case sits
/// above it, and every unfixed render sits below.
///
/// PF-027: lowering this to silence a failure inverts its purpose.  If it
/// trips, the fixture stopped producing a wide enough payload — widen the
/// fixture, or re-derive the bound from a fresh measurement of the render.
const LOG_RENDER_FLOOR: usize = 400;

/// Assert `raw` clears [`LOG_RENDER_FLOOR`], failing loud with the reason.
fn assert_gate_is_observable(raw: &[u8], label: &str) {
    assert!(
        raw.len() >= LOG_RENDER_FLOOR,
        "`git {label}` produced only {} B of raw output.  Below \
         {LOG_RENDER_FLOOR} B the ADR-001 guard could elect raw on its own and \
         this assertion could not distinguish a working gate from a missing one \
         (PF-027: widen the fixture, do not lower this bound).",
        raw.len()
    );
}

// ============================================================================
// git status — the porcelain record formats (F9, F13)
// ============================================================================

/// `--porcelain` is served verbatim, in every version spelling.
///
/// Git documents porcelain as a stability contract for scripts; skim answered
/// it with a prose summary (`status 1 untracked`), so anything parsing it read
/// garbage.  `user_has_flag`'s `=` rule is what makes one entry cover all three
/// spellings.
///
/// Measured on this fixture against the unfixed binary: bare `--porcelain` and
/// `=v1` were **already** byte-identical (33 B raw against a 97 B render, so
/// the ADR-001 guard elected raw on its own — ADR-022's "lucky, not correct"),
/// while `=v2` was **not** (142 B raw against the same 97 B render, so the
/// guard elected `Keep` and served the summary).  The `=v2` case is what makes
/// this test discriminate; the two v1 spellings are the contract stated for
/// completeness.
#[test]
fn status_porcelain_is_byte_identical_to_git() {
    let (_dir, repo) = contract_repo();
    for args in [
        vec!["status", "--porcelain"],
        vec!["status", "--porcelain=v1"],
        vec!["status", "--porcelain=v2"],
    ] {
        let raw = assert_byte_identical(&repo, &args);
        assert!(
            !raw.is_empty(),
            "fixture must be dirty, or `git {}` has nothing to protect",
            args.join(" ")
        );
    }
}

/// F9: `--porcelain=v2 --branch` keeps every `#`-prefixed header line.
///
/// The originally reported defect — a dropped `# branch.ab` — does not exist:
/// the ahead/behind counts are parsed and rendered correctly.  What the parser
/// really loses is `# branch.oid`, which has no prefix match anywhere in
/// `status.rs` and therefore no representation in any skim render, plus the
/// wholesale substitution of the format itself.  Both are fixed by the same
/// thing: not reaching the parser.  Asserting `# branch.oid` specifically is
/// what makes this non-vacuous — no summary render can produce it.
///
/// Measured on this fixture against the unfixed binary: 215 B of raw git
/// against a 97 B summary, exit 0, **zero** bytes on stderr.  That is ADR-022's
/// central example — adding `--branch` is what lets compression win, so the
/// same format is protected or reshaped depending on repository state.
#[test]
fn status_porcelain_v2_branch_keeps_every_header_line() {
    let (_dir, repo) = contract_repo();
    let raw = assert_byte_identical(&repo, &["status", "--porcelain=v2", "--branch"]);
    let text = String::from_utf8(raw).expect("porcelain v2 is UTF-8 on this fixture");

    for header in ["# branch.oid ", "# branch.head "] {
        assert!(
            text.lines().any(|l| l.starts_with(header)),
            "`{header}` must reach the reader verbatim; got:\n{text}"
        );
    }
    assert!(
        !text.lines().any(|l| l.starts_with("status ")),
        "skim's own summary header must not appear in a porcelain stream:\n{text}"
    );
}

/// `--porcelain -z` is byte-exact, including the absence of a trailing newline.
///
/// `-z` exists for deterministic splitting, and a NUL-terminated body never
/// ends in `\n`.  Measured at `c2b4378` on the real repository raw 13 B against
/// skim's 14 B, and on this fixture 33 B against 34 B — in both cases a final
/// `\n` after the terminating NUL, so every consumer splitting on NUL saw one
/// extra empty record.  Note bare `--porcelain` does **not** show the defect
/// (its body already ends in `\n`, so the conditional guard does not fire); the
/// NUL variants are the only place it is observable.
///
/// The gate routes this through `run_passthrough`, whose `write_to_stdout` does
/// not append a newline, so the byte is gone here; the separate
/// `emit_raw_passthrough_exact` fix covers the ADR-001 `Passthrough`-verdict
/// path, which a contract flag no longer reaches.
#[test]
fn status_porcelain_nul_stream_gains_no_trailing_newline() {
    let (_dir, repo) = contract_repo();
    let raw = assert_byte_identical(&repo, &["status", "--porcelain", "-z"]);

    assert!(
        raw.ends_with(b"\0"),
        "fixture precondition: a `-z` porcelain stream must end in NUL; got: {}",
        show(&raw)
    );
    let skim = served(&repo, &["status", "--porcelain", "-z"]);
    assert!(
        !skim.stdout.ends_with(b"\n"),
        "a NUL-delimited stream must not gain a trailing newline; got: {}",
        show(&skim.stdout)
    );
}

/// The gate matches `-z` inside a **bundled short cluster**.
///
/// `git status -sz` is a real invocation that an exact-token gate would miss.
/// Pinning `-sz` stops the cluster-awareness from
/// silently regressing into an exact-token match.
///
/// Measured on this fixture against the unfixed binary: 33 B raw against 34 B
/// — the same trailing-`\n`-after-NUL defect, reached through the bundled
/// spelling, so this case is non-vacuous as well as structural.
#[test]
fn status_short_nul_cluster_is_byte_identical_to_git() {
    let (_dir, repo) = contract_repo();
    let raw = assert_byte_identical(&repo, &["status", "-sz"]);
    assert!(
        raw.ends_with(b"\0") && !raw.ends_with(b"\n"),
        "fixture precondition: `git status -sz` must be NUL-terminated; got: {}",
        show(&raw)
    );
}

/// `-s` alone is NOT a contract and must keep reaching the status handler.
///
/// Short format is a human-facing format that the status handler answers, with
/// git's own text.  Adding `s` to `CONTRACT_SHORT_OPTS` would turn `skim git status
/// -sb` — which has its own pinned test in `cli_git.rs` — into raw passthrough,
/// so the exclusion is pinned here from the other side.
#[test]
fn status_short_alone_is_not_gated() {
    let (_dir, repo) = contract_repo();
    let plain = served(&repo, &["status", "-s"]);
    assert!(
        plain.status.success(),
        "`skim git status -s` must still run through the status handler; stderr: {}",
        show(&plain.stderr)
    );
    assert!(
        !plain.stdout.is_empty(),
        "`skim git status -s` on a dirty fixture must produce output"
    );
}

// ============================================================================
// git log — F6: six flags, all swallowed
// ============================================================================

/// F6: each stat-family flag on `git log` is served verbatim, and the five no
/// longer collapse onto one another.
///
/// The sharpest signature of the defect was that `--stat`, `--shortstat`,
/// `--numstat`, `--name-only` and `--name-status` all produced the *same*
/// 374 bytes: the flag reached git, git answered it, and `parse_log`'s
/// commit-line filter discarded the answer before rendering.  Pairwise
/// distinctness falsifies that mechanism directly — byte-identity alone would
/// not, because five wrong-but-equal answers and five right-and-different ones
/// are told apart only by comparing them to each other.
///
/// Re-measured on this fixture against the unfixed binary, and the signature
/// reproduces exactly: all five served **324 B**, byte-identical to one
/// another, against raw outputs of 730 / 903 / 951 / 1 039 / 1 738 B, at exit 0
/// with **zero** bytes on stderr.  Every one clears [`LOG_RENDER_FLOOR`], so
/// every one discriminates.
#[test]
fn log_stat_family_is_byte_identical_and_pairwise_distinct() {
    let (_dir, repo) = contract_repo();
    let flags = [
        "--stat",
        "--shortstat",
        "--numstat",
        "--name-only",
        "--name-status",
    ];

    let mut seen: Vec<(&str, Vec<u8>)> = Vec::new();
    for flag in flags {
        let raw = assert_byte_identical(&repo, &["log", flag, "-n", "3"]);
        assert_gate_is_observable(&raw, &format!("log {flag} -n 3"));
        for (other, bytes) in &seen {
            assert_ne!(
                bytes, &raw,
                "`git log {flag}` and `git log {other}` served identical bytes — \
                 that is the shape of the flag being swallowed, not honoured"
            );
        }
        seen.push((flag, raw));
    }

    let stat = &seen[0].1;
    let text = String::from_utf8_lossy(stat);
    assert!(
        text.contains(" | ") && text.contains("changed"),
        "`git log --stat` must carry its stat block; got:\n{text}"
    );
    // `commit <40 hex>` is raw git's shape and exists nowhere in skim's
    // vocabulary: `parse_log` renders an injected `%h`, a 7-character
    // abbreviation with no `commit ` prefix.  Three of them is positive proof
    // that the reader got git's bytes rather than a summary resembling them.
    let full_headers = text
        .lines()
        .filter(|l| {
            l.strip_prefix("commit ")
                .is_some_and(|h| h.len() >= 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        })
        .count();
    assert_eq!(
        full_headers, 3,
        "`git log --stat -n 3` must carry three full `commit <sha>` headers; got:\n{text}"
    );
}

/// F6, second mechanism: `--graph` no longer inverts the answer.
///
/// `--graph` prefixes every commit with `* `, so `is_commit_line`'s
/// `split_once(' ')` took `"*"` as the candidate hash, matched nothing, and
/// `parse_log` reported **`log no commits`** — 15 bytes, exit 0, empty stderr —
/// for a range containing three.  That is not a lossy summary but an inverted
/// answer, which a reader records as positive evidence of absence (the PF-021
/// shape).
///
/// This is also the file's strongest case.  Re-measured on this fixture against
/// the unfixed binary: 622 B of raw git against stdout whose whole content is
/// `log no commits\n`, 15 B, exit 0, zero stderr.  Because that render is 15 B,
/// the ADR-001 guard elects `Keep` for any raw output above roughly 20 B — so
/// nothing but the gate can be delivering these bytes.
#[test]
fn log_graph_serves_the_commits_and_not_no_commits() {
    let (_dir, repo) = contract_repo();
    let raw = assert_byte_identical(&repo, &["log", "--graph", "-n", "3"]);
    assert_gate_is_observable(&raw, "log --graph -n 3");

    let text = String::from_utf8_lossy(&raw);
    assert!(
        !text.contains("no commits"),
        "`git log --graph` must not report an empty range for a three-commit \
         fixture; got:\n{text}"
    );
    for subject in SUBJECTS {
        assert!(
            text.contains(subject),
            "`git log --graph` must carry the subject {subject:?}; got:\n{text}"
        );
    }
    let railed = text.lines().filter(|l| l.starts_with("* commit ")).count();
    assert_eq!(
        railed, 3,
        "`git log --graph -n 3` must carry three graph-railed commit headers; got:\n{text}"
    );
}

/// `--format` / `--pretty` still pass through after being hoisted out of
/// `log.rs` into the shared gate.
///
/// The hoist is behaviour-preserving for these two, and this is its regression
/// barrier: a mistake in the hoist shows up here rather than as a reshaped
/// custom format somebody notices in production.
#[test]
fn log_user_format_strings_survive_the_hoist() {
    let (_dir, repo) = contract_repo();
    for args in [
        vec!["log", "--format=%H", "-n", "3"],
        vec!["log", "--pretty=oneline", "-n", "3"],
    ] {
        let raw = assert_byte_identical(&repo, &args);
        assert!(
            !raw.is_empty(),
            "`git {}` must produce output",
            args.join(" ")
        );
    }
}

/// `--oneline` is NOT in the gate and must keep reaching the log handler.
///
/// `log.rs` answers it by stripping it and injecting an equivalent `--format`,
/// and three tests in `cli_git.rs` pin that behaviour.  This is the smoke check
/// that the hoist left the handler reachable.
///
/// # Why this asserts so little
///
/// There is no byte assertion available here in either direction.  Measured on
/// this fixture, the unfixed binary already serves raw for `--oneline` — 244 B
/// raw against a 257 B render, so the guard elects `Passthrough` — which means
/// "differs from raw" is false today and an `assert_ne!` here would fail on a
/// correct binary.  Equally, "equals raw" cannot distinguish the handler's
/// guard-elected passthrough from the gate having swallowed the flag.  The
/// exclusion itself is pinned where it is decidable: `non_contract_flags_are_not_gated`
/// in `cmd/git/mod.rs`'s unit tests asserts the predicate directly.
#[test]
fn log_oneline_still_reaches_the_log_handler() {
    let (_dir, repo) = contract_repo();
    let skim = served(&repo, &["log", "--oneline", "-n", "3"]);
    assert!(
        skim.status.success(),
        "`skim git log --oneline` must still run through the log handler; stderr: {}",
        show(&skim.stderr)
    );
    assert!(
        !skim.stdout.is_empty(),
        "`skim git log --oneline -n 3` on a three-commit fixture must produce output"
    );
}

/// An option that asks for more than commit lines gives git's own output.
///
/// The last three rows are not requests for content. They show the default for
/// an option that skim does not know.
#[test]
fn log_options_that_ask_for_content_are_byte_identical_to_git() {
    let (_dir, repo) = contract_repo();
    let range = format!("-L1,2:{}", TRACKED[0]);
    for flags in [
        &["-p"][..],
        &["-u"],
        &["--patch"],
        &["-U1"],
        &["--unified=1"],
        &["--patch-with-stat"],
        &["--patch-with-raw"],
        &["-c", "-p"],
        &["--cc", "-p"],
        &["-m", "-p"],
        &["-p", "-S", "a"],
        &["-p", "-Ga"],
        &["-pSa"],
        &["--oneline", "-p"],
        &["--word-diff", "-p"],
        &["--summary"],
        &["--dirstat"],
        &["--compact-summary"],
        &[range.as_str()],
        &["--decorate"],
        &["--date=iso"],
        &["--parents"],
    ] {
        let args = [&["log"], flags].concat();
        let raw = assert_byte_identical(&repo, &args);
        assert_gate_is_observable(&raw, &args.join(" "));
    }
}

#[test]
fn log_config_format_preserves_non_utf8_bytes() {
    let (_dir, repo) = contract_repo();
    let raw = assert_byte_identical(&repo, &["-c", "format.pretty=format:%xff", "log", "-1"]);
    assert_eq!(raw, [0xff]);
}

#[test]
fn log_notice_budget_fallback_preserves_non_utf8_bytes() {
    let (_dir, repo) = contract_repo();
    std::fs::write(repo.join("message"), [0xff, b'\n']).unwrap();
    git_in(
        &repo,
        &[
            "-c",
            "i18n.commitEncoding=ISO-8859-1",
            "commit",
            "--allow-empty",
            "-F",
            "message",
        ],
    );
    let raw = assert_byte_identical(
        &repo,
        &["-c", "i18n.logOutputEncoding=ISO-8859-1", "log", "-1"],
    );
    assert!(raw.starts_with(b"commit ") && raw.contains(&0xff));
}

#[test]
fn log_config_probe_ignores_git_config_file_override() {
    let (_dir, repo) = contract_repo();
    let args = ["-c", "format.pretty=format:%h", "log", "-3"];
    let raw = raw_git(&repo, &args);
    let skim = skim_git(&repo, &args)
        .env("GIT_CONFIG", "/dev/null")
        .output()
        .unwrap();
    assert!(raw.status.success() && skim.status.success());
    assert!(!raw.stdout.is_empty());
    assert_eq!(skim.stdout, raw.stdout);
    assert_eq!(skim.stderr, raw.stderr);
}

#[test]
fn log_path_named_abbrev_commit_does_not_hide_the_hash_notice() {
    let (_dir, repo) = contract_repo();
    std::fs::write(repo.join("--abbrev-commit"), "text\n").unwrap();
    git_in(&repo, &["add", "--", "--abbrev-commit"]);
    git_in(
        &repo,
        &[
            "commit",
            "-m",
            "add the path",
            "-m",
            &"body text ".repeat(30),
        ],
    );
    let skim = served(&repo, &["log", "--", "--abbrev-commit"]);
    assert!(skim.status.success());
    assert!(show(&skim.stdout).contains("add the path"));
    assert!(show(&skim.stderr).contains("full hashes"));
}

#[test]
fn log_count_limit_on_first_commit_serves_raw_but_later_keeps_short_view() {
    let (_dir, repo) = contract_repo();
    std::fs::write(
        repo.join("message"),
        format!("large commit\n\n{}", "body text\n".repeat(110_000)),
    )
    .unwrap();
    git_in(&repo, &["commit", "--allow-empty", "-F", "message"]);
    let raw = raw_git(&repo, &["log", "-1"]);
    let skim = served(&repo, &["log", "-1"]);
    assert!(raw.status.success() && skim.status.success());
    assert!(raw.stdout.len() > 1024 * 1024);
    assert!(skim.stdout == raw.stdout, "the first commit must be raw");
    assert_eq!(skim.stderr, raw.stderr);

    git_in(
        &repo,
        &[
            "commit",
            "--allow-empty",
            "-m",
            "small commit",
            "-m",
            &"body text ".repeat(30),
        ],
    );
    let skim = served(&repo, &["log"]);
    assert!(skim.status.success());
    let text = show(&skim.stdout);
    assert!(text.contains("small commit") && text.contains("large commit"));
    assert!(!text.contains("body text"));
    assert!(show(&skim.stderr).contains("full hashes"));
}

/// Each option that keeps the short view gives only commit lines in real git,
/// so the view has nothing to leave out.
#[test]
fn log_options_with_the_short_view_add_only_commit_lines() {
    let (_dir, repo) = contract_repo();
    let source = include_str!("../src/cmd/git/log.rs");
    let list = source
        .split_once("const COMMIT_SELECTION_FLAGS:")
        .and_then(|(_, rest)| rest.split_once("];"))
        .expect("the option list must exist")
        .0;
    let flags: Vec<&str> = list
        .lines()
        .filter_map(|line| line.split('"').nth(1))
        .collect();
    assert!(flags.len() > 50, "found only {} options", flags.len());

    for flag in flags {
        let option = match flag {
            "--after" | "--since" => format!("{flag}=2001-01-01"),
            "--before" | "--until" => format!("{flag}=2037-01-01"),
            "--author" | "--committer" | "--grep" => format!("{flag}=."),
            "--diff-filter" => format!("{flag}=AM"),
            "--exclude" | "--glob" => format!("{flag}=none"),
            "--max-count" | "--max-parents" => format!("{flag}=2"),
            "--min-parents" | "--skip" => format!("{flag}=1"),
            _ => flag.to_string(),
        };
        let mut args = vec!["log", option.as_str(), "--format=commit %h"];
        match flag {
            "--ancestry-path" => args.push("HEAD~1..HEAD"),
            "--pickaxe-all" | "--pickaxe-regex" => args.extend(["-S", "a"]),
            "--not" => args.push("HEAD~1"),
            "--follow" => args.extend(["--", TRACKED[0]]),
            _ => {}
        }
        let raw = raw_git(&repo, &args);
        assert!(raw.status.success(), "{args:?}: {}", show(&raw.stderr));
        let text = String::from_utf8_lossy(&raw.stdout);
        assert!(
            text.lines().all(|line| line.starts_with("commit ")),
            "{args:?} gives more than commit lines: {text}"
        );
    }
}

/// The options of the short view do not turn it off.
#[test]
fn log_selection_options_keep_the_short_view() {
    let (_dir, repo) = contract_repo();
    for (args, expected) in [
        (&["log"][..], &SUBJECTS[..]),
        (&["log", "-3"][..], &SUBJECTS[..]),
        (
            &["log", "-n", "3", "--no-merges", "--since=2001-01-01"][..],
            &SUBJECTS[..],
        ),
        (&["log", "-G.", "--author", "."][..], &SUBJECTS[..]),
        (
            &["log", "-S", "commit 1 ", "--author", "."][..],
            &SUBJECTS[1..],
        ),
        (&["log", "--", "-p"][..], &SUBJECTS[..0]),
    ] {
        let skim = served(&repo, args);
        assert!(skim.status.success(), "{args:?}: {}", show(&skim.stderr));
        let stdout = String::from_utf8_lossy(&skim.stdout);
        assert!(
            !stdout.contains("Author:"),
            "{args:?} must keep the short view: {stdout}"
        );
        for subject in SUBJECTS {
            assert_eq!(
                stdout.contains(subject),
                expected.contains(&subject),
                "{args:?}: {subject}"
            );
        }
    }
}

/// Diff markup that the hunk renderer does not read gives git's own output.
#[test]
fn diff_and_show_markup_flags_are_byte_identical_to_git() {
    let (_dir, repo) = contract_repo();
    for flag in [
        "--word-diff",
        "--word-diff-regex=.",
        "--output-indicator-new=>",
        "--output-indicator-old=<",
        "--output-indicator-context=|",
        "--patch-with-stat",
        "--patch-with-raw",
    ] {
        assert_byte_identical(&repo, &["diff", flag, "HEAD~1", "HEAD"]);
        assert_byte_identical(&repo, &["show", flag, "HEAD"]);
    }
}

// ============================================================================
// git diff — the hoisted spelling, and #576
// ============================================================================

/// `git diff`'s own stat-family gate still holds after the hoist.
///
/// A **move barrier, not a defect pin**: these flags were already gated in
/// `diff/mod.rs`, so the unfixed binary is byte-identical here too (measured).
/// Its job is to catch a mistake in the hoist — a flag dropped from the list
/// as it moved — rather than to demonstrate a fix.
#[test]
fn diff_stat_family_survives_the_hoist() {
    let (_dir, repo) = contract_repo();
    for flag in ["--stat", "--numstat", "--name-only", "--name-status"] {
        let raw = assert_byte_identical(&repo, &["diff", flag]);
        assert!(
            !raw.is_empty(),
            "fixture must have an unstaged modification, or `git diff {flag}` \
             has nothing to protect"
        );
    }
}

/// `--raw` is git's diff **record** format, and it is served verbatim on both
/// streams.
///
/// `:100644 100644 <pre> <post> M\tsrc/dirty.rs` — colon-prefixed,
/// tab-delimited, fixed field order, a format that exists to be split on.  It
/// is asserted here by actually splitting it, because a reflowed or
/// re-separated render still *mentions* the path.
///
/// # Where the non-vacuity comes from — and where it does not
///
/// Measured on this fixture against the unfixed binary, the two branches are
/// very different, and only one of them discriminates:
///
/// - **Differences present** (`git diff --raw`): 46 B raw against 46 B served,
///   exit 0, zero stderr — **already byte-identical**.  Not the ADR-001 guard:
///   under `SKIM_DEBUG=1` no guardrail banner fires and `--show-stats` reports
///   `0.0% reduction`.  It is the *empty-parse early return* — `--raw` is not a
///   unified diff, so `parse_unified_diff` yields no files and `run_diff`'s
///   `file_diffs.is_empty()` arm writes `raw_diff` straight to stdout before
///   `savings_decision` is ever consulted.  So this half is protected by the
///   **unified-diff parser failing**, which is a narrower accident than either
///   of ADR-022's two blunt mechanisms: it holds only while the parser cannot
///   read the format at all.
/// - **No differences** (`git diff --raw --cached`): raw writes 0 B on both
///   streams; the unfixed binary wrote **11 B** of `No changes\n` to stderr.
///   That is the discriminating half, and it is the same `#576` shape as
///   `--quiet` — skim-authored bytes on a stream the raw tool left empty.
///
/// Both are asserted, and the `--cached` case is what makes this test fail if
/// the `--raw` entry is removed from `MACHINE_CONTRACT_FLAGS`.
///
/// The stronger evidence for the entry is on `git log`, not `git diff`:
/// `git log --raw -n 3` served **324 B** against **1 695 B** of raw git at
/// exit 0 with zero stderr — byte-identical to what `--stat` served, i.e. the
/// flag swallowed without a trace, `parse_log`'s commit-line filter discarding
/// every `:100644` record.  That mechanism is the one
/// `log_stat_family_is_byte_identical_and_pairwise_distinct` already
/// characterises for its five siblings; the predicate-level guarantee for
/// `--raw` is pinned in `cmd/git/mod.rs`'s unit tests.
#[test]
fn diff_raw_record_format_is_byte_identical_on_both_streams() {
    let (_dir, repo) = contract_repo();

    // Differences present: one record line, exit 0.
    let raw = assert_byte_identical(&repo, &["diff", "--raw"]);
    let text = String::from_utf8(raw).expect("a `--raw` record is UTF-8 on this fixture");
    let records: Vec<&str> = text.lines().filter(|l| l.starts_with(':')).collect();
    assert_eq!(
        records.len(),
        1,
        "the fixture has exactly one unstaged modification, so `git diff --raw` \
         must carry exactly one `:`-prefixed record; got:\n{text}"
    );

    // Split it the way a caller would.  A render that reflowed the columns or
    // substituted the separator passes a "contains the path" check and fails
    // this one.
    let (fields, path) = records[0]
        .split_once('\t')
        .unwrap_or_else(|| panic!("a `--raw` record is tab-framed; got: {:?}", records[0]));
    assert_eq!(
        path, "src/dirty.rs",
        "the record's post-tab field is the path; got: {path:?}"
    );
    let cols: Vec<&str> = fields.split(' ').collect();
    assert_eq!(
        cols.len(),
        5,
        "a `--raw` record is `:<srcmode> <dstmode> <srcsha> <dstsha> <status>` — \
         five space-separated fields before the tab; got {cols:?}"
    );
    assert_eq!(
        cols[0], ":100644",
        "first field carries the colon prefix and the source mode; got: {:?}",
        cols[0]
    );
    assert_eq!(
        cols[4], "M",
        "the fixture modifies `src/dirty.rs`, so the status letter is `M`; got: {:?}",
        cols[4]
    );

    // No differences: the discriminating half.  Raw is silent on both streams;
    // the unfixed binary wrote `No changes\n` (11 B) to stderr.
    let staged = assert_byte_identical(&repo, &["diff", "--raw", "--cached"]);
    assert!(
        staged.is_empty(),
        "fixture precondition: nothing is staged, so `git diff --raw --cached` \
         must produce no records; got: {}",
        show(&staged)
    );
    let skim = served(&repo, &["diff", "--raw", "--cached"]);
    assert!(
        skim.stderr.is_empty(),
        "`--raw` with no differences must write nothing to stderr — not even \
         `No changes`; got: {}",
        show(&skim.stderr)
    );
    assert_eq!(
        skim.status.code(),
        Some(0),
        "`git diff --raw --cached` with nothing staged must exit 0"
    );
}

/// `#576`: `git diff --quiet` produces **no output at all**, on either stream.
///
/// `--quiet` is an exit-code contract: the answer is the status, and every byte
/// skim writes is output the caller explicitly asked not to receive.  On the
/// no-differences path `run_diff`'s empty-diff arm wrote `No changes` to stderr
/// — the reported defect, measured on this fixture against the unfixed binary
/// as exactly **11 bytes** (`No changes\n`) at exit 0.  The with-differences
/// path was already silent, because git exits 1 and the non-zero arm prints
/// nothing (measured: 0 B on both streams, exit 1); it is asserted here so a
/// later change cannot break it while fixing the other half.
///
/// The exit status is git's own: `run_passthrough` forwards the child's code
/// rather than collapsing it, so `--quiet`'s 0/1 contract holds and a code
/// above 1 stays distinguishable from "differences found" (see
/// `gated_runs_forward_gits_error_status_and_not_a_one`).
#[test]
fn diff_quiet_writes_nothing_and_forwards_its_exit_code() {
    let (_dir, repo) = contract_repo();

    // No differences: git exits 0 and writes nothing.
    let clean = served(&repo, &["diff", "--quiet", "--", "src/clean.rs"]);
    assert_eq!(
        clean.status.code(),
        Some(0),
        "`--quiet` on an unmodified path must exit 0"
    );
    assert!(
        clean.stdout.is_empty(),
        "`--quiet` must write nothing to stdout; got: {}",
        show(&clean.stdout)
    );
    assert!(
        clean.stderr.is_empty(),
        "#576: `--quiet` must write nothing to stderr — not even `No changes`; got: {}",
        show(&clean.stderr)
    );

    // Differences present: git exits 1 and writes nothing.
    let dirty = served(&repo, &["diff", "--quiet", "--", "src/dirty.rs"]);
    assert_eq!(
        dirty.status.code(),
        Some(1),
        "`--quiet` on a modified path must exit 1 — the flag's entire contract"
    );
    assert!(
        dirty.stdout.is_empty() && dirty.stderr.is_empty(),
        "`--quiet` must write nothing on either stream;\n  stdout: {}\n  stderr: {}",
        show(&dirty.stdout),
        show(&dirty.stderr)
    );

    // The control agrees on both, so the contract asserted above is git's and
    // not this file's invention (PF-026).
    for (path, code) in [("src/clean.rs", Some(0)), ("src/dirty.rs", Some(1))] {
        let raw = raw_git(&repo, &["diff", "--quiet", "--", path]);
        assert_eq!(
            raw.status.code(),
            code,
            "raw control: `git diff --quiet -- {path}`"
        );
        assert!(
            raw.stdout.is_empty() && raw.stderr.is_empty(),
            "raw control: `git diff --quiet -- {path}` must be silent"
        );
    }
}

/// `--exit-code` is `--quiet`'s contract with the diff still printed.
///
/// Measured byte-identical on the unfixed binary too — but for a reason worth
/// naming: git exits 1, and "non-zero exit ⇒ forward raw" is the *second* of
/// the two blunt mechanisms ADR-022 says were doing this work by accident.  It
/// protects only failing invocations, so `git diff --exit-code` on an
/// unmodified tree (exit 0) had no protection at all.  The gate makes the
/// behaviour intentional on both branches rather than incidental on one.
#[test]
fn diff_exit_code_is_byte_identical_and_forwards_status() {
    let (_dir, repo) = contract_repo();

    // Differences present: git prints the diff and exits 1.
    let raw = assert_byte_identical(&repo, &["diff", "--exit-code", "--", "src/dirty.rs"]);
    assert!(
        !raw.is_empty(),
        "`git diff --exit-code` on a modified path must print the diff"
    );
    let skim = served(&repo, &["diff", "--exit-code", "--", "src/dirty.rs"]);
    assert_eq!(
        skim.status.code(),
        Some(1),
        "`--exit-code` must report 1 when differences exist"
    );

    // No differences: exit 0 and silence.  This is the branch the non-zero-exit
    // mechanism never covered, so it is the discriminating half — the unfixed
    // binary wrote `No changes` to stderr here.
    let clean = served(&repo, &["diff", "--exit-code", "--", "src/clean.rs"]);
    assert_eq!(
        clean.status.code(),
        Some(0),
        "`--exit-code` must report 0 when no differences exist"
    );
    assert!(
        clean.stdout.is_empty() && clean.stderr.is_empty(),
        "`--exit-code` on an unmodified path must be silent on both streams;\n  \
         stdout: {}\n  stderr: {}",
        show(&clean.stdout),
        show(&clean.stderr)
    );
}

/// A gated run reports git's own error status, and never a bare `1`.
///
/// `--quiet` and `--exit-code` answer with the status, and for them `1` means
/// "differences found".  Git reports an unusable revision as `128`.  If the
/// gated path folds every non-zero code to `1`, a caller that branches on
/// `$? -eq 1` reads "bad revision" as "the tree has changes".
///
/// The raw control is asserted to exit 128 first, so the contract is git's and
/// not this file's invention (PF-026).  The stderr comparison keeps the
/// error text as git wrote it.
#[test]
fn gated_runs_forward_gits_error_status_and_not_a_one() {
    let (_dir, repo) = contract_repo();

    for args in [
        vec!["diff", "--exit-code", "no-such-rev"],
        vec!["diff", "--quiet", "no-such-rev"],
    ] {
        let label = args.join(" ");
        let raw = raw_git(&repo, &args);
        assert_eq!(
            raw.status.code(),
            Some(128),
            "raw control: `git {label}` must exit 128 for an unusable revision"
        );

        let skim = served(&repo, &args);
        assert_eq!(
            skim.status.code(),
            Some(128),
            "`skim git {label}`: git's own status must reach the caller, not a \
             bare 1 that reads as \"differences found\""
        );
        assert_eq!(
            String::from_utf8_lossy(&skim.stderr),
            String::from_utf8_lossy(&raw.stderr),
            "`skim git {label}`: git's error text must reach the caller unchanged"
        );
    }
}

/// A failed compressed view gives the exit code of git.
///
/// These commands have no contract flag, so they reach the handlers and not
/// `run_passthrough`.  A bare `1` hides the difference between "git refused the
/// command" (128, 129) and the `1` that git itself gives.
#[test]
fn a_failed_git_view_gives_the_exit_code_of_git() {
    let (_dir, repo) = contract_repo();
    let outside = tempfile::tempdir().expect("tempdir must succeed");

    let inside: &[&[&str]] = &[
        &["status", "--no-such-flag"],
        &["log", "no-such-rev"],
        &["log", "--json", "no-such-rev"],
        &["diff", "no-such-rev"],
        &["diff", "--no-such-flag"],
        &["diff", "--json", "no-such-rev"],
        &["show", "no-such-rev"],
        &["show", "--json", "no-such-rev"],
        &["show", "HEAD:no-such-file.rs"],
        &["fetch", "no-such-remote"],
        &["push", "no-such-remote"],
        &["commit", "--no-such-flag"],
    ];
    let no_repo: &[&[&str]] = &[
        &["status"],
        &["log"],
        &["diff"],
        &["show"],
        &["fetch"],
        &["push"],
        &["commit", "-m", "x"],
    ];

    let mut wrong = Vec::new();
    for (dir, cases) in [(repo.as_path(), inside), (outside.path(), no_repo)] {
        for args in cases {
            let label = args.join(" ");
            // `--json` belongs to skim, so git does not get it.
            let typed: Vec<&str> = args.iter().copied().filter(|a| *a != "--json").collect();
            let raw = raw_git(dir, &typed).status.code();
            assert!(
                matches!(raw, Some(128 | 129)),
                "raw control: `git {label}` must end with 128 or 129, got {raw:?}"
            );
            let skim = served(dir, args).status.code();
            if skim != raw {
                wrong.push(format!("git {label}: git {raw:?}, skim {skim:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A `1` of git stays a `1`: a commit with nothing to commit.
#[test]
fn a_commit_with_nothing_to_commit_still_gives_one() {
    let (_dir, repo) = contract_repo();
    let args = ["commit", "-m", "x", "--", "src/clean.rs"];
    assert_eq!(raw_git(&repo, &args).status.code(), Some(1), "raw control");
    assert_eq!(served(&repo, &args).status.code(), Some(1));
}

// ============================================================================
// A failed gated run keeps the URL user-info scrub
// ============================================================================
//
// `run_parsed_command` removes URL user-info from both streams when git fails,
// and `push -q` / `--quiet` / `--porcelain` used to pass through it.  The gate
// routes them to `run_passthrough` instead, so that sink carries the same
// scrub on a non-zero exit.  The success path is left alone: a contract format
// such as `log --format=%B` must keep its bytes.

/// The user-info text every case below plants in a URL.  It is a placeholder.
const USERINFO_MARKER: &str = "FAKEPASS";

/// Add `origin` to the fixture repo.
fn add_origin(repo: &std::path::Path, url: &str) {
    git_in(repo, &["remote", "add", "origin", url]);
}

/// A bare local remote whose `pre-receive` hook rejects every push and writes
/// a URL that carries [`USERINFO_MARKER`] to its stderr.
///
/// Git relays that text to the client as a `remote:` line, verbatim — which is
/// what a server banner or a hook that echoes its own clone URL does.  This is
/// the case that discriminates: for a plain connection failure git strips the
/// user-info out of its own message, so a test against a closed port passes
/// whether or not skim scrubs anything.
#[cfg(unix)]
fn add_rejecting_origin(repo: &std::path::Path) {
    let parent = repo.parent().expect("fixture repo has a parent dir");
    let remote = parent.join("remote.git");
    git_in(
        parent,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    let hooks = remote.join("hooks");
    std::fs::create_dir_all(&hooks).expect("create hooks dir");
    let hook = hooks.join("pre-receive");
    common::write_executable(
        &hook,
        format!(
            "#!/bin/sh\necho \"denied: see https://user:{USERINFO_MARKER}@127.0.0.1:1/x.git\" >&2\nexit 1\n"
        )
        .as_bytes(),
    );
    add_origin(repo, remote.to_str().unwrap());
}

/// A failed gated `push` relays the remote's own text, minus the URL user-info.
///
/// The control is asserted to carry the marker first, so its absence on the
/// subject's side is evidence and not an artefact of an empty message.  The
/// rest of each stream stays git's own bytes: the comparison is against the
/// control with exactly the `user:<marker>@` run removed.
#[cfg(unix)]
#[test]
fn failed_gated_push_strips_url_user_info_from_remote_output() {
    let (_dir, repo) = contract_repo();
    add_rejecting_origin(&repo);

    for flag in ["-q", "--quiet", "--porcelain"] {
        let args = ["push", flag, "origin", "main"];
        let label = args.join(" ");

        let raw = raw_git(&repo, &args);
        assert_eq!(
            raw.status.code(),
            Some(1),
            "precondition: the remote hook must reject `git {label}`"
        );
        let raw_stderr = String::from_utf8_lossy(&raw.stderr).into_owned();
        assert!(
            raw_stderr.contains(USERINFO_MARKER),
            "precondition: raw `git {label}` must carry the marker, or \
             this case proves nothing.  stderr: {}",
            show(&raw.stderr)
        );

        let skim = served(&repo, &args);
        let stdout = String::from_utf8_lossy(&skim.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&skim.stderr).into_owned();

        assert!(
            !stdout.contains(USERINFO_MARKER) && !stderr.contains(USERINFO_MARKER),
            "`skim git {label}`: a failed run must not relay URL user-info.\n  \
             stdout: {}\n  stderr: {}",
            show(&skim.stdout),
            show(&skim.stderr)
        );
        assert_eq!(
            stderr,
            raw_stderr.replace(&format!("user:{USERINFO_MARKER}@"), ""),
            "`skim git {label}`: stderr must be git's own bytes with only the \
             user-info removed"
        );
        assert_eq!(
            skim.stdout, raw.stdout,
            "`skim git {label}`: stdout carries no user-info here, so it must \
             stay git's own bytes"
        );
        assert_eq!(
            skim.status.code(),
            raw.status.code(),
            "`skim git {label}`: exit status must match the raw tool's"
        );
    }
}

/// A failed gated `push` to a remote URL with user-info never relays it.
///
/// Port 1 is closed, so no network host is involved.  Git already removes the
/// user-info from its own `unable to access` message, so this case holds with
/// or without skim's scrub; it pins that the marker never appears on either
/// stream for this common failure.  The rejecting-remote case above is the one
/// that discriminates.
#[test]
fn failed_gated_push_to_a_closed_port_never_relays_user_info() {
    let (_dir, repo) = contract_repo();
    add_origin(
        &repo,
        &format!("https://user:{USERINFO_MARKER}@127.0.0.1:1/x.git"),
    );

    for flag in ["-q", "--porcelain"] {
        let args = ["push", flag, "origin", "main"];
        let skim = served(&repo, &args);

        assert!(
            !skim.status.success(),
            "precondition: `skim git push {flag}` to a closed port must fail"
        );
        assert!(
            !String::from_utf8_lossy(&skim.stdout).contains(USERINFO_MARKER)
                && !String::from_utf8_lossy(&skim.stderr).contains(USERINFO_MARKER),
            "`skim git push {flag}`: the URL user-info must not appear on either stream.\n  \
             stdout: {}\n  stderr: {}",
            show(&skim.stdout),
            show(&skim.stderr)
        );
    }
}

// ============================================================================
// The gate vs. `--json` — skim's OWN machine contract (ADR-022 regression)
// ============================================================================
//
// The gate is keyed on "flags and syntax the caller typed" (ADR-022,
// Consequences).  `--json` is such a flag, and what it asks for is *skim's*
// machine-readable envelope — so honouring it is not a false negative in the
// gate: the machine contract this caller requested is the JSON envelope, not
// git's porcelain.
//
// The gate as first landed fired ahead of every handler, while `--json` is
// extracted *inside* handlers (`extract_output_format`) and `run_passthrough`
// forwarded the user's argv to git unfiltered.  So a skim-only flag reached
// git and git rejected it.  Measured on this branch before the fix:
//
//   $ skim git status --porcelain --json
//   error: unknown option `json'
//   usage: git status [<options>] [--] [<pathspec>...]
//   exit=1                                    (0 B on stdout)
//
// against `c2b4378`, which served a 2 500 B JSON envelope at exit 0 with the
// class-1 marker on stderr.  `docs/commands.md`'s "All subcommands support `--json`
// for machine-readable output" was false for every
// (contract flag × compressed subcommand) pair.
//
// Asserting the exit code is the point: the defect's signature is exit 1 with
// an empty stdout, and a test that only inspected stdout for JSON-ish text
// would also pass on a future recurrence that returns nothing at all.

/// Subcommands that own both a compressing handler and a `--json` envelope,
/// each paired with a contract flag that is real git on that subcommand.
///
/// `status`/`log` are the two the gate *introduced* the defect on (`c2b4378`
/// served JSON for both); `diff` is the one it inherited, because
/// `diff/mod.rs`'s own pre-hoist gate had the identical bug.  All three are
/// listed because `docs/commands.md` states the contract for all of them.
/// The second element is a top-level key the subcommand's envelope must carry.
/// Asserting a *named* key rather than "parses as JSON" is what keeps this
/// non-vacuous: `status`/`log` are keyed `operation`, `git diff`'s modelled
/// envelope is keyed `files_changed`, and its empty-parse envelope — which is
/// what a `--stat` payload produces, since `--stat` emits no `diff --git`
/// header for `parse_diff` to find — is keyed `files` + `raw`.  A single
/// shared key would have to be weakened to something all three satisfy, and
/// "is a JSON object" is satisfied by `{}`.
const JSON_WITH_CONTRACT_FLAG: &[(&[&str], &str)] = &[
    (&["status", "--porcelain", "--json"], "operation"),
    (&["status", "--porcelain=v2", "--json"], "operation"),
    (&["status", "-z", "--json"], "operation"),
    (&["log", "--stat", "-n", "2", "--json"], "operation"),
    (&["log", "--name-only", "-n", "2", "--json"], "operation"),
    (&["diff", "--stat", "--json"], "raw"),
];

/// Assert `skim git <args>` produced a JSON envelope at exit 0.
///
/// Parses the payload rather than substring-matching it: a `--json` contract
/// that emits something merely JSON-*shaped* is the defect one layer down.
fn assert_json_envelope(repo: &std::path::Path, args: &[&str], required_key: &str) {
    let label = args.join(" ");
    let skim = served(repo, args);

    assert_eq!(
        skim.status.code(),
        Some(0),
        "`skim git {label}` must exit 0 — exit 1 with empty stdout is the \
         signature of `--json` being forwarded to git.\n  stdout: {}\n  stderr: {}",
        show(&skim.stdout),
        show(&skim.stderr)
    );
    assert!(
        !skim.stdout.is_empty(),
        "`skim git {label}` must write a JSON envelope to stdout; stderr: {}",
        show(&skim.stderr)
    );

    let text = String::from_utf8(skim.stdout.clone())
        .unwrap_or_else(|e| panic!("`skim git {label}`: stdout must be UTF-8 JSON: {e}"));
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| {
        panic!("`skim git {label}`: stdout must parse as JSON ({e});\n  got: {text}")
    });
    assert!(
        parsed.get(required_key).is_some(),
        "`skim git {label}`: the envelope must carry a `{required_key}` key;\n  got: {text}"
    );
}

/// The regression: `--json` alongside a contract flag reaches the handler.
///
/// Covers the matrix rather than one case — the gate is one shared arm over
/// seven subcommands, so a fix that repaired `status` alone would leave the
/// same defect live on its siblings.
#[test]
fn json_with_a_contract_flag_still_serves_skims_envelope() {
    let (_dir, repo) = contract_repo();
    for (args, required_key) in JSON_WITH_CONTRACT_FLAG {
        assert_json_envelope(&repo, args, required_key);
    }
}

/// Control: `--json` with no contract flag must keep working.
///
/// This is the half of the matrix that never broke.  Pinning it stops a fix
/// aimed at the gate from being "corrected" into one that disarms `--json`
/// generally.
#[test]
fn json_without_a_contract_flag_still_serves_skims_envelope() {
    let (_dir, repo) = contract_repo();
    for (args, required_key) in [
        (vec!["status", "--json"], "operation"),
        (vec!["log", "-n", "2", "--json"], "operation"),
        (vec!["diff", "--json"], "files_changed"),
    ] {
        assert_json_envelope(&repo, &args, required_key);
    }
}

/// Do not regress the gate itself: a contract flag WITHOUT `--json` stays raw.
///
/// The `--json` fix narrows the gate's guard, and the failure mode of getting
/// that narrowing wrong is the gate declining on argv it must still catch.
/// Every pair below is the `--json` case from
/// [`JSON_WITH_CONTRACT_FLAG`] with the `--json` token removed, so the two
/// tests bracket the guard from both sides.
#[test]
fn contract_flag_without_json_is_still_served_raw() {
    let (_dir, repo) = contract_repo();
    for args in [
        vec!["status", "--porcelain"],
        vec!["status", "--porcelain=v2"],
        vec!["status", "-z"],
        vec!["log", "--stat", "-n", "2"],
        vec!["log", "--name-only", "-n", "2"],
        vec!["diff", "--stat"],
    ] {
        assert_byte_identical(&repo, &args);
    }
}

/// `--json` *after* a bare `--` is a pathspec, not skim's view flag.
///
/// `extract_json_flag` accepts only a bare `--json` before the separator, so
/// the gate's `--json` check must use the same rule or the two disagree: a gate
/// that disarmed here would route `-- --json` into a handler that then forwards
/// it to git as a pathspec, which is a different answer than git's own.
///
/// Measured identical on `c2b4378` and on this branch — git treats `--json` as
/// a pathspec that matches nothing, so the contract is "whatever git says",
/// which is what [`assert_byte_identical`] asserts.
#[test]
fn json_after_the_separator_does_not_disarm_the_gate() {
    let (_dir, repo) = contract_repo();
    assert_byte_identical(&repo, &["status", "--porcelain", "--", "--json"]);
    assert_byte_identical(&repo, &["diff", "--stat", "--", "--json"]);
}

// ============================================================================
// The gate vs. `--mode` — inert on a contract format, and must not reach git
// ============================================================================
//
// `--mode` gets the OPPOSITE answer to `--json`, and the asymmetry is the
// finding rather than an inconsistency.  `--json` names an output contract skim
// can actually produce for these subcommands, so the gate stands down and the
// handler serves it.  `--mode` selects a *view of source code*, and a
// `--stat` / `--numstat` / `--porcelain` payload is not source code — there is
// no view to select.  So the gate must keep firing, which means the token has
// to be dropped from the forwarded argv instead.
//
// Unlike `--json`, this was never a `c2b4378` regression: the per-command
// spellings in `diff/mod.rs` and `show.rs` forwarded `--mode` to git too, so
// both binaries error identically —
//
//   $ skim git diff --stat --mode=full        # c2b4378 AND this branch
//   error: invalid option: --mode=full
//   exit=1
//
// — which is why the ledger records the gate as having *widened* a defect the
// hoisted spellings already had, rather than as having introduced one.

/// `--mode` alongside a contract flag serves git's bytes instead of erroring.
///
/// Both spellings (`--mode=v` and `--mode v`) and both a mode that is
/// byte-faithful (`full`) and one that is lossy (`pseudo`), because the strip
/// must be value-agnostic: it drops the flag because the *payload* has no view
/// to select, not because a particular value happens to be a no-op.
#[test]
fn mode_flag_with_a_contract_flag_serves_raw_instead_of_erroring() {
    let (_dir, repo) = contract_repo();
    for (args, without) in [
        (
            vec!["diff", "--stat", "--mode=full"],
            vec!["diff", "--stat"],
        ),
        (
            vec!["diff", "--numstat", "--mode", "pseudo"],
            vec!["diff", "--numstat"],
        ),
        (
            vec!["log", "--stat", "-n", "2", "--mode=structure"],
            vec!["log", "--stat", "-n", "2"],
        ),
    ] {
        let label = args.join(" ");
        let skim = served(&repo, &args);
        let raw = raw_git(&repo, &without);

        assert_eq!(
            skim.status.code(),
            raw.status.code(),
            "`skim git {label}` must exit as git does for `git {}` — a skim-only \
             flag must never reach git.\n  stderr: {}",
            without.join(" "),
            show(&skim.stderr)
        );
        assert_eq!(
            skim.stdout,
            raw.stdout,
            "`skim git {label}` is still a machine contract, so the payload must \
             be git's own bytes for `git {}`.\n  raw  ({} B): {}\n  skim ({} B): {}",
            without.join(" "),
            raw.stdout.len(),
            show(&raw.stdout),
            skim.stdout.len(),
            show(&skim.stdout),
        );
    }
}

/// `git diff` + a contract flag + `--json` keeps git's bytes INSIDE the
/// envelope.
///
/// This is the evidence that settles the design question for the one
/// subcommand where it was genuinely open.  `git diff --stat` emits no
/// `diff --git` header, so `parse_diff` models nothing and the handler takes
/// its empty-parse branch — and that branch carries git's own `--stat` output
/// verbatim in a `raw` field.  So routing to the handler costs the caller
/// nothing: they receive the JSON they asked for *and* the contract bytes the
/// gate would have served, byte-for-byte, in one payload.
///
/// Had this field not existed, the honest answer for `diff` would have been
/// the other one — keep the gate armed and disclose the dropped `--json` —
/// because handing a stat payload to the AST pipeline and rendering `files: []`
/// with the bytes discarded is F6 rebuilt inside a JSON envelope.
#[test]
fn diff_contract_flag_with_json_carries_gits_own_bytes_in_the_envelope() {
    let (_dir, repo) = contract_repo();

    for flag in ["--stat", "--numstat", "--shortstat"] {
        let label = format!("diff {flag} --json");
        let skim = served(&repo, &["diff", flag, "--json"]);
        assert_eq!(
            skim.status.code(),
            Some(0),
            "`skim git {label}` must exit 0; stderr: {}",
            show(&skim.stderr)
        );

        let text = String::from_utf8(skim.stdout).expect("envelope must be UTF-8");
        let parsed: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("`skim git {label}`: stdout must be JSON ({e}): {text}"));

        let carried = parsed
            .get("raw")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("`skim git {label}`: envelope must carry `raw`: {text}"));

        let raw = raw_git(&repo, &["diff", flag]);
        let expected = String::from_utf8(raw.stdout).expect("git --stat output is UTF-8");
        assert_eq!(
            carried, expected,
            "`skim git {label}`: the `raw` field must carry git's own bytes for \
             `git diff {flag}` verbatim, or the contract was lost inside the envelope"
        );
    }
}

/// Where the `--json` route IS lossy, the loss is disclosed (ADR-011 class-1).
///
/// `git log --stat --json` is the case that makes the `--json` guard arguable:
/// `parse_log` renders one line per commit and drops the stat blocks, so the
/// envelope carries strictly less than git wrote.  That is not a silent
/// substitution — it is the disclosed path, and `ParsedCommandOptions` has no
/// `Default` precisely so no handler can emit an envelope without stating its
/// `Completeness`.  Asserting the marker is what distinguishes "the caller
/// opted into a summarised machine format" from the defect ADR-022 names,
/// which is loss with no marker at all.
///
/// Measured on `c2b4378`, which served this same envelope:
/// `271 lines omitted (2 of 273 shown)`.
#[test]
fn lossy_json_route_still_fires_its_class_one_marker() {
    let (_dir, repo) = contract_repo();
    let skim = served(&repo, &["log", "--stat", "-n", "2", "--json"]);

    assert_eq!(skim.status.code(), Some(0), "must exit 0");

    let err = String::from_utf8_lossy(&skim.stderr);
    assert!(
        err.contains("SKIM_PASSTHROUGH=1"),
        "a lossy `--json` view must carry its class-1 marker and remedy — the \
         marker is unconditional, and `served()` removes `SKIM_DEBUG`, so its \
         absence would mean the disclosure is gated;\n  stderr: {}",
        show(&skim.stderr)
    );
    assert!(
        err.contains("omitted") || err.contains("not the full tool output"),
        "the marker must state what was withheld;\n  stderr: {}",
        show(&skim.stderr)
    );
}

// ============================================================================
// No contract flag + `--json` may yield a FALSE envelope
// ============================================================================
//
// The SECOND regression this gate produced, found after landing.  `--json`
// disarms the gate (see the section above), and on `git log` that routes the
// contract payload into `parse_log`, whose `is_commit_line` filter is written
// for the `%h`-shaped format `run_log` injects *for itself*.  A payload that
// filter cannot read is not summarised badly — it is summarised as ABSENT.
//
// Measured at `69d7d57` on this fixture, all four at exit 0 with the ADR-011
// class-1 marker firing:
//
//   skim git log --graph     -n 3 --json  ->  "summary": "no commits"
//   skim git log --format=%H -n 3 --json  ->  "summary": "no commits"
//   skim git log --pretty=%H -n 3 --json  ->  "summary": "no commits"
//   skim git log -z          -n 3 --json  ->  "summary": "1 commit"
//
// `"no commits"` over a three-commit range is not a lossy view of three
// commits, it is the opposite answer — a reader records absence as positive
// evidence (the PF-021 shape).  And a *disclosed* false claim is worse than an
// undisclosed one: the marker tells the reader that bytes were withheld, which
// invites them to trust the summary that remains.  `-z` is the worst of the
// four on that axis, because the mechanism that broke the count also broke the
// counter — `output.lines()` sees the NUL-joined range as one line, so the
// marker degrades to the countless wording and cannot state a shortfall.
//
// # Why this section does NOT call `assert_gate_is_observable`
//
// [`LOG_RENDER_FLOOR`] exists because a byte-identity assertion on the TEXT
// path also passes on an unfixed binary whenever the ADR-001 net-savings guard
// elects raw on its own.  That cannot happen here: `run_log`'s
// `OutputFormat::Json` arm never consults `savings_decision` at all — JSON is
// exempt from *substitution* (ADR-011) — so an unfixed binary serves its
// envelope regardless of byte counts.  On this path the floor would be a
// precondition that measures nothing.

/// `cmd/git/mod.rs::MACHINE_CONTRACT_FLAGS`, mirrored, plus the `-z` cluster
/// short from its companion `CONTRACT_SHORT_OPTS`.
///
/// `rskim` is bin-only (no `src/lib.rs`), so an integration test cannot import
/// the const and this list is a hand mirror.  The drift barrier is on the other
/// side: `mod.rs::tests::contract_flag_set_is_mirrored_by_the_integration_test`
/// pins the set's size and names this file, so adding an entry there fails until
/// it is added here.
///
/// `--format` and `--pretty` carry a value because that is the only form git
/// accepts on `log`; `user_has_flag`'s `=` rule makes the bare and valued
/// spellings the same entry, which
/// `mod.rs::tests::every_contract_flag_is_recognised_alone` covers.
const CONTRACT_FLAGS: &[&str] = &[
    "--porcelain",
    "--null",
    "-z",
    "--stat",
    "--shortstat",
    "--numstat",
    "--name-only",
    "--name-status",
    "--raw",
    "--check",
    "--quiet",
    "-q",
    "--exit-code",
    "--graph",
    "--format=%H",
    "--pretty=%H",
    "--word-diff",
    "--word-diff-regex=.",
    "--output-indicator-new=>",
    "--output-indicator-old=<",
    "--output-indicator-context=|",
    "--patch-with-stat",
    "--patch-with-raw",
];

/// The `log` contract flags whose payload `parse_log` provably cannot read.
///
/// Mirrors `log.rs::COMMIT_SHAPE_BREAKING_FLAGS` plus its `-z` short.  Each
/// member reshapes the commit LINE — replaces the format, replaces the record
/// separator, or prefixes it — as opposed to appending a block beside it, which
/// is what the stat family does and why the stat family is absent.
const LOG_SHAPE_BREAKING: &[&str] = &["--format=%H", "--pretty=%H", "--graph", "-z"];

/// Read the commit count out of a `parse_log` summary.
///
/// `parse_log` emits exactly three spellings — `no commits`, `1 commit`,
/// `{n} commits` — so an unrecognised one is a renderer change this test must
/// fail on rather than silently skip (PF-025: an assertion that quietly stops
/// applying is worse than one that fails).
fn commits_claimed(summary: &str, label: &str) -> usize {
    match summary {
        "no commits" => 0,
        "1 commit" => 1,
        other => other
            .strip_suffix(" commits")
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or_else(|| {
                panic!(
                    "`skim git {label}`: unrecognised `git log` summary spelling \
                     {other:?} — `parse_log`'s renderer changed, so this test can \
                     no longer read the claim it exists to check"
                )
            }),
    }
}

/// How many commits the fixture actually has, obtained without skim and
/// without any format flag.
///
/// Derived rather than hard-coded (PF-031) and independent of every mechanism
/// under test: `rev-list --count` cannot inherit `is_commit_line`'s blindness.
fn fixture_commit_count(repo: &std::path::Path) -> usize {
    let out = raw_git(repo, &["rev-list", "--count", "HEAD"]);
    assert!(
        out.status.success(),
        "`git rev-list --count HEAD` must succeed"
    );
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("`git rev-list --count` must print an integer")
}

/// Every contract flag on `git log` with `--json`: whatever is served, it must
/// not state something false.
///
/// Two admissible outcomes, and the test asserts the CLAIM in both:
///
/// - a JSON envelope, whose commit count must equal ground truth; or
/// - git's own bytes, which must be byte-identical to `git log <flag>` without
///   `--json` — the skim-only token must never reach git.
///
/// Asserting the count rather than the exit code is the whole point: every one
/// of the four measured defects exited **0**, so an exit-code test passes
/// against all of them.  Asserting the count also keeps the stat family in
/// scope rather than exempting it — `--stat` and its siblings drop their blocks
/// under a disclosed class-1 count, but the number of commits they report is
/// still required to be true here.
#[test]
fn no_contract_flag_with_json_yields_a_false_log_envelope() {
    let (_dir, repo) = contract_repo();
    let expected = fixture_commit_count(&repo);
    assert!(
        expected >= 2,
        "the fixture must carry at least two commits, or a `1 commit` claim \
         would be indistinguishable from the truth and `-z`'s defect would pass \
         (PF-027: widen the fixture, do not weaken the assertion); got {expected}"
    );

    for &flag in CONTRACT_FLAGS {
        let bare = vec!["log", flag, "-n", "3"];
        let args = vec!["log", flag, "-n", "3", "--json"];
        let label = args.join(" ");
        let raw = raw_git(&repo, &bare);
        let skim = served(&repo, &args);

        // A non-zero raw exit has two causes here and neither is skim's to
        // answer: git rejects the flag on `log` (`--porcelain`, `--null`), or
        // the flag IS an exit-code contract (`--exit-code`).  Neither reaches
        // an envelope, so there is no claim to check — only that skim ends with
        // git's own code.
        if !raw.status.success() {
            assert_eq!(
                skim.status.code(),
                raw.status.code(),
                "`skim git {label}`: `git {}` fails, so skim must give its exit code \
                 rather than inventing an answer.\n  stdout: {}\n  stderr: {}",
                bare.join(" "),
                show(&skim.stdout),
                show(&skim.stderr)
            );
            continue;
        }

        assert_eq!(
            skim.status.code(),
            Some(0),
            "`skim git {label}`: `git {}` succeeds, so skim must too.\n  stderr: {}",
            bare.join(" "),
            show(&skim.stderr)
        );

        let text = String::from_utf8_lossy(&skim.stdout).into_owned();
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(envelope) if envelope.get("summary").is_some() => {
                let summary = envelope["summary"].as_str().unwrap_or_else(|| {
                    panic!("`skim git {label}`: `summary` must be a string: {text}")
                });
                assert_eq!(
                    commits_claimed(summary, &label),
                    expected,
                    "`skim git {label}`: the envelope claims {summary:?} for a \
                     {expected}-commit range.  A machine-readable envelope may be \
                     terse; it may not be WRONG.\n  raw ({} B): {}\n  envelope: {text}",
                    raw.stdout.len(),
                    show(&raw.stdout)
                );
                assert_eq!(
                    envelope["details"].as_array().map(Vec::len),
                    Some(expected),
                    "`skim git {label}`: `details` must carry one entry per commit \
                     claimed, or a NUL-joined record passes by claiming a count \
                     that matches its own collapsed detail list.\n  envelope: {text}"
                );
            }
            // No envelope: the gate stayed armed and git's own bytes were
            // served.  Byte-identity is the claim to check, and stdout alone is
            // not enough — the `--json` token must not have reached git.
            _ => {
                assert_eq!(
                    skim.stdout,
                    raw.stdout,
                    "`skim git {label}`: no envelope was served, so the payload \
                     must be git's own bytes for `git {}` — a skim-only flag must \
                     never reach git.\n  raw  ({} B): {}\n  skim ({} B): {}",
                    bare.join(" "),
                    raw.stdout.len(),
                    show(&raw.stdout),
                    skim.stdout.len(),
                    show(&skim.stdout)
                );
            }
        }
    }
}

/// The four shape-breaking `log` flags serve git's own bytes, on both
/// descriptors.
///
/// The mechanism half of the fix, named so a reverted narrowing fails with the
/// flag in the message rather than as a count mismatch one layer away.  Also
/// pins the ADR-011 classification: serving raw here loses nothing relative to
/// git, so it is class 2 — debug-gated — and `served()` removes `SKIM_DEBUG`,
/// so any stderr byte skim adds by default would be a misclassification.
#[test]
fn shape_breaking_log_flags_with_json_serve_gits_own_bytes() {
    let (_dir, repo) = contract_repo();

    for &flag in LOG_SHAPE_BREAKING {
        let bare = vec!["log", flag, "-n", "3"];
        let raw = raw_git(&repo, &bare);
        assert!(
            raw.status.success() && !raw.stdout.is_empty(),
            "precondition: `git {}` must produce output, or this case proves \
             nothing",
            bare.join(" ")
        );

        let args = vec!["log", flag, "-n", "3", "--json"];
        let label = args.join(" ");
        let skim = served(&repo, &args);

        assert_eq!(
            skim.stdout,
            raw.stdout,
            "`skim git {label}`: `parse_log` cannot read a {flag} payload, so the \
             gate must stay armed and serve git's bytes for `git {}`.\n  \
             raw  ({} B): {}\n  skim ({} B): {}",
            bare.join(" "),
            raw.stdout.len(),
            show(&raw.stdout),
            skim.stdout.len(),
            show(&skim.stdout)
        );
        assert_eq!(
            skim.status.code(),
            raw.status.code(),
            "`skim git {label}`: exit status must match the raw tool's"
        );
        assert_eq!(
            String::from_utf8_lossy(&skim.stderr),
            String::from_utf8_lossy(&raw.stderr),
            "`skim git {label}`: this is a lossless raw serve, so every skim \
             notice on it is ADR-011 class-2 and debug-gated — zero added bytes \
             by default"
        );
    }
}

/// Across `log`, `diff` and `status`: an envelope must never report an EMPTY
/// payload for a non-empty one.
///
/// The generalisable half of the same defect, stated once for the whole
/// population rather than per subcommand.  There is exactly one legitimate way
/// to serve an empty modelled payload — carry git's own bytes beside it, which
/// is what `run_diff`'s empty-parse branch does in its `raw` field (PF-037's
/// resolution: an empty parse is a successful parse of zero files, not a
/// failure).  So `raw` is the escape, and it must hold git's bytes **verbatim**
/// rather than merely exist: a field documented to carry a tool's raw bytes and
/// filled with something else is PF-037 rule (3).
///
/// Measured at `69d7d57`: `diff` satisfies this for all six of its record and
/// stat flags, `status` satisfies it for all three of its, and `log --graph`
/// was the sole violation — `details: []` with no `raw` field at all.
#[test]
fn no_contract_flag_with_json_reports_an_empty_payload_for_a_non_empty_one() {
    let (_dir, repo) = contract_repo();

    for subcmd in ["log", "diff", "status"] {
        // `diff` and `status` read the dirty working tree the fixture leaves;
        // `log` needs a bound or it walks the whole history.
        let tail: &[&str] = if subcmd == "log" { &["-n", "3"] } else { &[] };

        for &flag in CONTRACT_FLAGS {
            let mut bare = vec![subcmd, flag];
            bare.extend_from_slice(tail);
            let raw = raw_git(&repo, &bare);
            // Nothing to under-report: git either refused the flag or wrote
            // nothing. Both are covered by the per-subcommand tests above.
            if !raw.status.success() || raw.stdout.is_empty() {
                continue;
            }

            let mut args = bare.clone();
            args.push("--json");
            let label = args.join(" ");
            let skim = served(&repo, &args);
            let text = String::from_utf8_lossy(&skim.stdout).into_owned();
            let Ok(envelope) = serde_json::from_str::<serde_json::Value>(&text) else {
                // No envelope was served, so the only admissible answer is
                // git's own bytes for the same argv without `--json`.  The
                // log-only `no_contract_flag_with_json_yields_a_false_log_envelope`
                // does not reach the `diff` and `status` cells.
                assert_eq!(
                    skim.stdout,
                    raw.stdout,
                    "`skim git {label}`: no envelope was served, so the payload \
                     must be git's own bytes for `git {}`.\n  raw  ({} B): {}\n  \
                     skim ({} B): {}",
                    bare.join(" "),
                    raw.stdout.len(),
                    show(&raw.stdout),
                    skim.stdout.len(),
                    show(&skim.stdout)
                );
                continue;
            };

            // The modelled payload: `details` for the `GitResult` subcommands,
            // `files` for `git diff`'s own envelope.
            let modelled = envelope
                .get("details")
                .or_else(|| envelope.get("files"))
                .and_then(serde_json::Value::as_array);
            let claims_empty = modelled.is_some_and(Vec::is_empty)
                || envelope
                    .get("summary")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|s| s.starts_with("no "));
            if !claims_empty {
                continue;
            }

            let carried = envelope
                .get("raw")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_else(|| {
                    panic!(
                        "`skim git {label}`: the envelope reports an EMPTY payload \
                         while `git {}` wrote {} B.  An empty modelled payload is \
                         admissible only when git's own bytes are carried in `raw`; \
                         here there is no `raw` field, so absence is served as \
                         evidence.\n  raw: {}\n  envelope: {text}",
                        bare.join(" "),
                        raw.stdout.len(),
                        show(&raw.stdout)
                    )
                });
            assert_eq!(
                carried.as_bytes(),
                raw.stdout.as_slice(),
                "`skim git {label}`: `raw` must carry git's own bytes for \
                 `git {}` verbatim, or the contract was lost inside the envelope",
                bare.join(" ")
            );
        }
    }
}
