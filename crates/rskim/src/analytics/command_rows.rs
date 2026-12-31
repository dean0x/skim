//! Safe labels and totals for the By Command table.

use std::collections::{BTreeMap, btree_map::Entry};

use super::{CommandType, family_word, file_command_key};
use crate::cmd::{is_known_subcommand, session_sidecar::is_safe_marker_tool};

fn command_row_label(command_type: &str, original_cmd: &str, mode: &str) -> String {
    if command_type == "file" {
        return file_command_key(mode);
    }
    // The row holds no command text.
    if command_type == CommandType::AfterRun.as_str() {
        return "view after a run".to_owned();
    }

    // A control character belongs to the word and makes that word unsafe.
    let mut words = original_cmd
        .split([' ', '\t'])
        .filter(|word| !word.is_empty());
    let first = words.next().unwrap_or_default();
    let second = words.next();
    let third = words.next();

    if let ("skim", Some(family), Some(kind)) =
        (first, second, CommandType::from_stored(command_type))
        && Some(family) == family_word(command_type)
    {
        // Only a producer's listed program can add a third word.
        if let Some(program) = third
            && kind.recorded_programs().contains(&program)
            && is_safe_marker_tool(program)
        {
            return format!("skim {family} {program}");
        }
        return format!("skim {family}");
    }

    match (first, second) {
        ("skim", Some(subcommand)) if is_known_subcommand(subcommand) => {
            format!("skim {subcommand}")
        }
        (name, _) if is_safe_marker_tool(name) => name.to_owned(),
        _ => "(other)".to_owned(),
    }
}

/// This limit bounds the Rust map, not SQLite storage for the source groups.
pub(crate) const MAX_COMMAND_LABELS: usize = 10_000;
const COMMAND_LABEL_ROWS: usize = 15;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "By Command has more than {MAX_COMMAND_LABELS} labels; use skim stats --ledger or skim stats --format json"
)]
pub(crate) struct TooManyCommandLabels;

pub(crate) struct RawCommandGroup<'a> {
    pub(crate) command_type: &'a str,
    pub(crate) original_cmd: &'a str,
    pub(crate) mode: &'a str,
    pub(crate) invocations: u64,
    pub(crate) tokens_saved: u64,
    pub(crate) avg_savings_pct: f64,
    pub(crate) avg_duration_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CommandLabelRow {
    pub(crate) label: String,
    pub(crate) invocations: u64,
    pub(crate) tokens_saved: u128,
    pub(crate) avg_savings_pct: f64,
    pub(crate) avg_duration_ms: f64,
}

#[derive(Default)]
struct Acc {
    invocations: u64,
    tokens_saved: u128,
    savings_pct_sum: f64,
    duration_ms_sum: f64,
}

#[derive(Default)]
pub(crate) struct CommandRowFold {
    rows: BTreeMap<String, Acc>,
}

impl CommandRowFold {
    pub(crate) fn add(&mut self, group: RawCommandGroup<'_>) -> Result<(), TooManyCommandLabels> {
        let label = command_row_label(group.command_type, group.original_cmd, group.mode);
        let at_limit = self.rows.len() == MAX_COMMAND_LABELS;
        let acc = match self.rows.entry(label) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(_) if at_limit => return Err(TooManyCommandLabels),
            Entry::Vacant(entry) => entry.insert(Acc::default()),
        };
        acc.invocations = acc.invocations.saturating_add(group.invocations);
        acc.tokens_saved += u128::from(group.tokens_saved);
        acc.savings_pct_sum += group.avg_savings_pct * group.invocations as f64;
        acc.duration_ms_sum += group.avg_duration_ms * group.invocations as f64;
        Ok(())
    }

    #[must_use]
    pub(crate) fn finish(self) -> Vec<CommandLabelRow> {
        let mut rows: Vec<_> = self
            .rows
            .into_iter()
            .map(|(label, acc)| {
                // SQLite COUNT(*) is positive for each group and fits in i64 across all groups.
                debug_assert!(
                    acc.invocations > 0,
                    "a command label must have at least one invocation"
                );
                let invocations = acc.invocations.max(1) as f64;
                CommandLabelRow {
                    label,
                    invocations: acc.invocations,
                    tokens_saved: acc.tokens_saved,
                    avg_savings_pct: acc.savings_pct_sum / invocations,
                    avg_duration_ms: acc.duration_ms_sum / invocations,
                }
            })
            .collect();
        rows.sort_unstable_by(|a, b| {
            b.tokens_saved
                .cmp(&a.tokens_saved)
                .then_with(|| a.label.cmp(&b.label))
        });
        rows.truncate(COMMAND_LABEL_ROWS);
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_rows_label_table() {
        for (family, command, mode, expected) in [
            (
                "file",
                "skim /private/sample.rs",
                "structure",
                "file/structure",
            ),
            (
                "test",
                " \tskim\ttest   cargo --sample",
                "",
                "skim test cargo",
            ),
            ("fileops", "skim file ls --sample", "", "skim file ls"),
            ("test", "/usr/bin/cargo build", "", "(other)"),
            ("test", "bad\u{1b}name --sample", "", "(other)"),
            ("test", "bad\u{202e}name --sample", "", "(other)"),
            ("test", "skim test cargo\u{202e} --sample", "", "skim test"),
            ("test", "skim stats --verbose", "", "skim stats"),
            ("test", "cargo build --sample", "", "cargo"),
            ("test", " \t", "", "(other)"),
        ] {
            assert_eq!(
                command_row_label(family, command, mode),
                expected,
                "{command:?}"
            );
        }
    }

    #[test]
    fn command_rows_unknown_family_never_selects_a_program() {
        for command in ["skim deploy cargo", "skim deploy prod"] {
            assert_eq!(command_row_label("deploy", command, ""), "skim");
        }
    }

    #[test]
    fn command_rows_mismatched_family_never_selects_a_program() {
        assert_eq!(command_row_label("test", "skim build cargo", ""), "skim");
        assert_eq!(command_row_label("pkg", "skim test cargo", ""), "skim");
    }

    #[test]
    fn command_rows_control_characters_do_not_split_words() {
        for delimiter in ['\r', '\n', '\x0c'] {
            let command = format!("skim{delimiter}test cargo");
            assert_eq!(command_row_label("test", &command, ""), "(other)");
        }
    }

    #[test]
    fn command_rows_omit_safe_looking_arguments() {
        for (family, command, expected) in [
            ("log", "skim log private-name", "skim log"),
            ("test", "skim test private-name", "skim test"),
            ("git", "skim git status", "skim git"),
        ] {
            assert_eq!(command_row_label(family, command, ""), expected);
        }
    }

    #[test]
    fn command_rows_keep_listed_programs_for_their_own_families() {
        for (family, programs) in [
            ("test", crate::cmd::test::KNOWN_RUNNERS),
            ("pkg", crate::cmd::PKG_TOOLS),
            ("infra", crate::cmd::INFRA_TOOLS),
            ("db", crate::cmd::DB_TOOLS),
            ("fileops", crate::cmd::FILE_TOOLS),
            ("lint", crate::cmd::lint::KNOWN_LINTERS),
        ] {
            let word = if family == "fileops" { "file" } else { family };
            for program in programs {
                let expected = format!("skim {word} {program}");
                let command = format!("{expected} --sample");
                assert_eq!(command_row_label(family, &command, ""), expected);
            }
        }
        for family in ["build", "git", "log", "heatmap"] {
            let expected = format!("skim {family}");
            let command = format!("{expected} cargo");
            assert_eq!(command_row_label(family, &command, ""), expected);
        }
    }

    fn group(original_cmd: &str, tokens_saved: u64) -> RawCommandGroup<'_> {
        RawCommandGroup {
            command_type: "test",
            original_cmd,
            mode: "",
            invocations: 1,
            tokens_saved,
            avg_savings_pct: 20.0,
            avg_duration_ms: 100.0,
        }
    }

    #[test]
    fn command_rows_fold_labels_from_the_recording_formatter() {
        use crate::cmd::format_analytics_label;

        for (command_type, family, program, expected) in [
            ("test", "test", "cargo", "skim test cargo"),
            ("pkg", "pkg", "npm", "skim pkg npm"),
            ("infra", "infra", "kubectl", "skim infra kubectl"),
            ("db", "db", "psql", "skim db psql"),
            ("fileops", "file", "ls", "skim file ls"),
            ("lint", "lint", "eslint", "skim lint eslint"),
            ("build", "build", "cargo", "skim build"),
        ] {
            let command = format_analytics_label(family, program, "--version");
            let mut fold = CommandRowFold::default();
            fold.add(RawCommandGroup {
                command_type,
                ..group(&command, 100)
            })
            .unwrap();

            let labels: Vec<_> = fold.finish().into_iter().map(|row| row.label).collect();
            assert_eq!(labels, [expected]);
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "a command label must have at least one invocation")]
    fn command_rows_assert_positive_invocations_in_debug_builds() {
        let mut fold = CommandRowFold::default();
        fold.add(RawCommandGroup {
            invocations: 0,
            ..group("skim test cargo", 0)
        })
        .unwrap();

        let _ = fold.finish();
    }

    #[test]
    fn command_rows_merge_with_call_weighted_averages() {
        let mut fold = CommandRowFold::default();
        fold.add(group("skim test cargo --sample", 70)).unwrap();
        fold.add(RawCommandGroup {
            invocations: 3,
            avg_savings_pct: 60.0,
            avg_duration_ms: 80.0,
            ..group("skim test cargo --other", 50)
        })
        .unwrap();

        assert_eq!(
            fold.finish(),
            [CommandLabelRow {
                label: "skim test cargo".into(),
                invocations: 4,
                tokens_saved: 120,
                avg_savings_pct: 50.0,
                avg_duration_ms: 85.0,
            }]
        );
    }

    #[test]
    fn command_rows_break_ties_by_label_before_the_top_15_cut() {
        let mut fold = CommandRowFold::default();
        for i in 0..40 {
            let saved = if i % 3 == 0 { 200 } else { 100 };
            fold.add(group(&format!("cmd_{i:02}"), saved)).unwrap();
        }
        let labels: Vec<_> = fold.finish().into_iter().map(|row| row.label).collect();
        let expected: Vec<_> = (0..40)
            .step_by(3)
            .chain([1])
            .map(|i| format!("cmd_{i:02}"))
            .collect();
        assert_eq!(labels, expected);
    }

    #[test]
    fn command_rows_keep_wide_saved_totals() {
        let mut fold = CommandRowFold::default();
        let largest_sql_sum = i64::MAX as u64;
        for suffix in ["a", "b", "c"] {
            fold.add(group(&format!("cargo test {suffix}"), largest_sql_sum))
                .unwrap();
        }
        let rows = fold.finish();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tokens_saved, 3 * u128::from(largest_sql_sum));
    }

    #[test]
    fn command_rows_rank_wide_totals_before_the_top_15_cut() {
        let mut fold = CommandRowFold::default();
        let largest_sql_sum = i64::MAX as u64;
        for i in 0..14 {
            for suffix in ["a", "b", "c"] {
                fold.add(group(&format!("cmd_{i:02} {suffix}"), largest_sql_sum))
                    .unwrap();
            }
        }
        for (name, extra) in [("a_smaller", 3), ("z_larger", 4)] {
            for (suffix, saved) in [("a", largest_sql_sum), ("b", largest_sql_sum), ("c", extra)] {
                fold.add(group(&format!("{name} {suffix}"), saved)).unwrap();
            }
        }

        let rows = fold.finish();
        assert_eq!(rows.len(), 15);
        assert_eq!(rows[14].label, "z_larger");
        assert_eq!(rows[14].tokens_saved, u128::from(u64::MAX) + 3);
    }

    #[test]
    fn command_rows_merge_unknown_file_modes() {
        let mut fold = CommandRowFold::default();
        for mode in ["/private/first", "bad\u{1b}mode"] {
            fold.add(RawCommandGroup {
                command_type: "file",
                mode,
                ..group("", 7)
            })
            .unwrap();
        }

        let rows = fold.finish();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "file/(other)");
        assert_eq!(rows[0].invocations, 2);
        assert_eq!(rows[0].tokens_saved, 14);
    }

    #[test]
    fn command_rows_accept_existing_labels_at_the_limit() {
        let mut fold = CommandRowFold::default();
        for i in 0..10_000 {
            fold.add(group(&format!("cmd_{i:05}"), 10)).unwrap();
        }
        fold.add(group("cmd_00000 --sample", 10)).unwrap();
        assert_eq!(fold.add(group("cmd_10000", 10)), Err(TooManyCommandLabels));

        let first = &fold.finish()[0];
        assert_eq!(first.label, "cmd_00000");
        assert_eq!(first.invocations, 2);
        assert_eq!(first.tokens_saved, 20);
    }
}
