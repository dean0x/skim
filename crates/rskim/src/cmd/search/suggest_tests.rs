//! Tests for the corrected command: the split of the command line and the
//! globs. The integration tests run the printed commands.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|&arg| arg.to_owned()).collect()
}

#[test]
fn the_split_command_line_prints_as_typed() {
    for args in [
        &["-iwF", "a b", "-C3"][..],
        &["-il", "-g", "*.rs", "-g!x", "--type=rust", "x"],
        &["-iC", "3", "--root", "dir", "--", "-x"],
        &["-", "-n"],
        &["--tokens", "x", "name"],
    ] {
        let line = CommandLine::read(&strings(args)).expect("known flags");
        assert_eq!(line.argv(), strings(args), "{args:?}");
    }
}

#[test]
fn a_flag_inside_a_short_group_is_dropped_alone() {
    for (args, want) in [
        (&["-icw", "two words"][..], &["-iw", "two words"][..]),
        (&["-c", "two words"], &["two words"]),
        (&["-lC3", "two words"], &["-l", "two words"]),
        (&["-ciC3", "x"], &["-ci", "x"]),
        (&["-lC", "3", "x"], &["-l", "x"]),
    ] {
        let mut line = CommandLine::read(&strings(args)).expect("known flags");
        line.fix_list_flags().expect("one list flag");
        assert_eq!(line.argv(), strings(want), "{args:?}");
    }
}

#[test]
fn an_unknown_flag_or_a_doubtful_value_gives_no_split() {
    for args in [
        &["--bogus", "x"][..],
        &["-z", "x"],
        &["-lz", "x"],
        &["--max-lines", "x"],
        &["--mode", "x"],
        &["x", "-n", "20"],
    ] {
        assert!(CommandLine::read(&strings(args)).is_none(), "{args:?}");
    }
}

#[test]
fn a_path_glob_is_anchored_and_escaped() {
    for (rel, is_dir, want) in [
        ("src", true, "src/**"),
        ("src/a.rs", false, "src/a.rs"),
        ("a.rs", false, "/a.rs"),
        ("!a/b.rs", false, "/!a/b.rs"),
        ("#a", true, "/#a/**"),
        ("-a", true, "/-a/**"),
        ("[x]{a,b}*?\\", true, "\\[x\\]\\{a,b\\}\\*\\?\\\\/**"),
    ] {
        assert_eq!(path_glob(rel, is_dir), want, "{rel:?}");
    }
}
