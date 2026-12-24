use super::*;
use serde_json::json;

fn rules(permissions: Value) -> UserRules {
    let mut rules = UserRules::default();
    rules
        .add_settings(&json!({ "permissions": permissions }), "Bash")
        .expect("the settings have the documented shape");
    rules
}

fn denied(rule: &str, command: &str) -> Verdict {
    rules(json!({ "deny": [rule] })).verdict(command)
}

fn asked(rule: &str, command: &str) -> Verdict {
    rules(json!({ "ask": [rule] })).verdict(command)
}

#[test]
fn no_rule_is_clear() {
    assert_eq!(UserRules::default().verdict("git log"), Verdict::Clear);
    assert_eq!(rules(json!({})).verdict("git log"), Verdict::Clear);
    assert_eq!(denied("Bash(git push *)", "git log"), Verdict::Clear);
}

/// The rows of the wildcard table in the public permissions page.
#[test]
fn a_deny_rule_matches_as_documented() {
    let rows: &[(&str, &[&str])] = &[
        ("Bash(npm run build)", &["npm run build"]),
        (
            "Bash(npm run *)",
            &["npm run build", "npm run test --watch", "npm run"],
        ),
        ("Bash(npm run:*)", &["npm run build", "npm run"]),
        (
            "Bash(git log * main)",
            &["git log --oneline main", "git log -5 main"],
        ),
        (
            "Bash(git * main)",
            &["git merge main", "git -c a=b diff main"],
        ),
        ("Bash(* --version)", &["node --version"]),
        ("Bash(ls *)", &["ls -la", "ls"]),
        ("Bash(ls*)", &["ls -la", "lsof"]),
        ("Bash(* --help *)", &["npm --help x"]),
        ("Bash", &["git log"]),
        ("Bash(*)", &["git log"]),
        ("Bash(:*)", &["git log"]),
        ("Bash()", &["git log"]),
        ("B*", &["git log"]),
        ("*", &["git log"]),
        ("Bash( git  log * )", &["git log -n 1"]),
        ("Bash(grep \"a b\" f)", &["grep \"a b\" f"]),
    ];
    for (rule, commands) in rows {
        for command in *commands {
            assert_eq!(denied(rule, command), Verdict::Deny, "{rule} / {command}");
            assert_eq!(asked(rule, command), Verdict::Ask, "{rule} / {command}");
        }
    }
}

#[test]
fn a_rule_for_another_command_or_tool_is_clear() {
    for (rule, command) in [
        ("Bash(npm run *)", "npm install"),
        ("Bash(git log * main)", "git push origin main"),
        ("Bash(ls *)", "lsof"),
        ("Bash(git:* push)", "git log push"),
        ("Bash(git log *)", "grep \"git log\" f"),
        ("Bash(git log *)", "echo a \"b; git log\""),
        ("Read(git log *)", "git log"),
        ("bash(git log *)", "git log"),
        ("B*(git log *)", "git log"),
        ("Bash(run_in_background:true)", "git log"),
        ("mcp__*", "git log"),
    ] {
        assert_eq!(denied(rule, command), Verdict::Clear, "{rule} / {command}");
    }
}

#[test]
fn a_rule_matches_each_segment_of_a_command() {
    for command in [
        "git log",
        "ls && git log",
        "ls || git log",
        "ls; git log",
        "ls;git log",
        "git log;ls",
        "ls | git log",
        "ls |& git log",
        "ls & git log",
        "ls\ngit log",
        "(git log)",
        "A=1 b_2=\"x y\" git log",
        "git log 2>&1",
        "git log 2>/dev/null",
        "2> err.txt git log",
        "git 2>/dev/null log",
        "git log &>/dev/null",
        "git log < in.txt",
        "git log # a note",
        "git \"log\"",
        "'git' lo\\g",
    ] {
        assert_eq!(denied("Bash(git log)", command), Verdict::Deny, "{command}");
    }
}

/// A rule that matches only the start of a command never denies.
#[test]
fn a_match_that_is_wider_than_documented_asks() {
    for (rule, command) in [
        ("Bash(npm run build)", "npm run build --watch"),
        ("Bash(* --help *)", "npm --help"),
        ("Bash(git * main)", "git push origin main --force"),
    ] {
        assert_eq!(denied(rule, command), Verdict::Ask, "{rule} / {command}");
    }
}

#[test]
fn a_deny_rule_wins_over_an_ask_rule() {
    let both = rules(json!({ "ask": ["Bash(git *)"], "deny": ["Bash(git log *)"] }));
    assert_eq!(both.verdict("git log"), Verdict::Deny);
    assert_eq!(both.verdict("git status"), Verdict::Ask);
}

#[test]
fn a_command_above_a_bound_asks_when_a_rule_exists() {
    let segments = vec!["ls"; MAX_SEGMENTS + 1].join(" && ");
    let words = vec!["a"; MAX_WORDS + 2].join(" ");
    for command in [segments.as_str(), words.as_str(), "ls 'open", "ls \\"] {
        assert_eq!(denied("Bash(git *)", command), Verdict::Ask);
        assert_eq!(UserRules::default().verdict(command), Verdict::Clear);
    }
    let at_bound = vec!["ls"; MAX_SEGMENTS].join(" && ");
    assert_eq!(denied("Bash(git *)", &at_bound), Verdict::Clear);
}

fn file_verdict(prepare: impl FnOnce(&Path)) -> (Verdict, bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    prepare(&path);
    let mut rules = UserRules::default();
    rules.add_settings_file(&path, "Bash");
    (rules.verdict("git log"), rules.unknown().is_some())
}

#[test]
fn a_file_without_rules_is_clear() {
    for text in [
        "{}",
        r#"{"permissions":{}}"#,
        r#"{"permissions":{"allow":["Bash(git log)"]}}"#,
    ] {
        let found = file_verdict(|path| std::fs::write(path, text).unwrap());
        assert_eq!(found, (Verdict::Clear, false), "{text}");
    }
    assert_eq!(file_verdict(|_| {}), (Verdict::Clear, false), "no file");
}

#[test]
fn a_file_that_cannot_be_understood_asks() {
    let too_large = format!("{{}}{}", " ".repeat(MAX_RULES_FILE_BYTES as usize));
    let too_many = json!({ "permissions": { "deny": vec!["Bash(x)"; MAX_RULES + 1] } });
    for text in [
        "",
        "{",
        "[]",
        r#"{"permissions":[]}"#,
        r#"{"permissions":{"deny":"Bash(x)"}}"#,
        r#"{"permissions":{"ask":[1]}}"#,
        r#"{"permissions":{"deny":["Bash(x"]}}"#,
        too_large.as_str(),
        too_many.to_string().as_str(),
    ] {
        let found = file_verdict(|path| std::fs::write(path, text).unwrap());
        assert_eq!(
            found,
            (Verdict::Ask, true),
            "{}",
            &text[..text.len().min(60)]
        );
    }
    let not_text = file_verdict(|path| std::fs::write(path, b"{\"a\":\"\xff\"}").unwrap());
    assert_eq!(not_text, (Verdict::Ask, true));
    let folder = file_verdict(|path| std::fs::create_dir(path).unwrap());
    assert_eq!(folder, (Verdict::Ask, true));
}

/// A deny rule that was read before a broken file still denies.
#[test]
fn a_broken_file_does_not_hide_a_deny_rule() {
    let mut found = rules(json!({ "deny": ["Bash(git log *)"] }));
    found.mark_unknown(Path::new("broken.json"));
    assert_eq!(found.verdict("git log"), Verdict::Deny);
    assert_eq!(found.verdict("git status"), Verdict::Ask);
}

#[cfg(unix)]
#[test]
fn a_link_to_a_rules_file_is_followed() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let linked = |text: &'static str| {
        file_verdict(move |path| {
            let target = path.with_file_name("dotfiles.json");
            std::fs::write(&target, text).unwrap();
            symlink("dotfiles.json", path).unwrap();
        })
    };
    let deny = r#"{"permissions":{"deny":["Bash(git log)"]}}"#;
    assert_eq!(linked(deny), (Verdict::Deny, false));
    assert_eq!(linked("{}"), (Verdict::Clear, false));

    let broken = file_verdict(|path| symlink("absent.json", path).unwrap());
    assert_eq!(broken, (Verdict::Ask, true));
    let looped = file_verdict(|path| symlink("settings.json", path).unwrap());
    assert_eq!(looped, (Verdict::Ask, true));

    // SAFETY: geteuid has no preconditions. Root reads a file of mode 000.
    if unsafe { libc::geteuid() } != 0 {
        let locked = file_verdict(|path| {
            std::fs::write(path, "{}").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        });
        assert_eq!(locked, (Verdict::Ask, true));
    }
}

#[test]
fn a_rule_can_name_the_full_typed_command() {
    for (rule, command) in [
        ("Bash(A=1 git log *)", "A=1 git log -n 1"),
        ("Bash(git log 2>&1)", "git log 2>&1"),
        ("Bash(git log 2>&1)", "A=1 git log 2>&1"),
        ("Bash(ls && git log)", "ls && git log"),
        ("Bash(grep \\(x\\) *)", "grep \"(x)\" a.txt"),
    ] {
        assert_eq!(denied(rule, command), Verdict::Deny, "{rule} / {command}");
    }
    assert_eq!(denied("Bash(A=1 git log *)", "git log"), Verdict::Clear);
    assert_eq!(denied("Bash(git log 2>&1)", "git log"), Verdict::Clear);
}

/// `$'…'` has its own escapes, so the end of the word is not certain.
#[test]
fn a_word_with_shell_escapes_asks() {
    assert_eq!(denied("Bash(rm *)", "ls $'\\'' && git log"), Verdict::Ask);
}
