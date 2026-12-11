use super::*;
use crate::cmd::graph::build::Stamp;
use crate::cmd::graph::read::GraphSource;
use crate::cmd::search::roles::Unlabelled;
use crate::cmd::search::scan::digest;
use crate::cmd::search::universe::LeftOut;
use std::{fs, path::Path};

fn open(dir: &Path) -> GraphSource {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    GraphSource::open(Some(dir), &pool).unwrap()
}

fn scan(path: &str, text: &str) -> SeedScan {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(path), text).unwrap();
    let source = open(dir.path());
    seeds(&source, source.target(path).unwrap()).unwrap()
}

#[test]
fn seeds_are_distinct_top_level_names_in_byte_order() {
    let scan = scan(
        "target.rs",
        "fn z() { fn nested() {} }\nmod m { fn member() {} }\nstruct A {}\nimpl A { fn method() {} }\nfn z() {}\nfn é() {}\nfn a() {}\n",
    );
    let (set, loss) = scan.select();
    assert_eq!(loss.scan_state(), SeedScanState::Verified);
    assert_eq!(set.iter().collect::<Vec<_>>(), ["A", "a", "m", "z", "é"]);
    assert_eq!((loss.demand, loss.kept, loss.cut, loss.long), (5, 5, 0, 0));

    let (set, _) = self::scan("target.ts", "class C { method() {} }\nfunction top() {}\n").select();
    assert_eq!(set.iter().collect::<Vec<_>>(), ["C", "top"]);
}

#[test]
fn barrel_and_anonymous_default_exports_have_no_seeds() {
    for text in [
        "export { A } from './a';\nexport * from './b';\n",
        "export default function () {}\n",
        "export default class {}\n",
    ] {
        let (set, loss) = scan("target.ts", text).select();
        assert_eq!(loss.scan_state(), SeedScanState::Verified, "{text}");
        assert_eq!(set.iter().count(), 0, "{text}");
    }
}

fn assert_seeds(path: &str, text: &str, expected: &[&str]) {
    let (set, loss) = scan(path, text).select();
    assert_eq!(loss.scan_state(), SeedScanState::Verified);
    assert_eq!(set.iter().collect::<Vec<_>>(), expected);
}

#[test]
fn anonymous_default_function_does_not_seed_nested_functions() {
    assert_seeds(
        "target.ts",
        "export default function () { function localFn() {} }\nexport function namedFn() {}",
        &["namedFn"],
    );
}

#[test]
fn anonymous_default_class_does_not_seed_members() {
    assert_seeds("target.ts", "export default class { member() {} }", &[]);
}

#[test]
fn anonymous_default_class_does_not_hide_a_top_level_sibling() {
    assert_seeds(
        "target.ts",
        "export default class { member() {} }\nexport function namedFn() {}",
        &["namedFn"],
    );
}

#[test]
fn arrow_initializer_keeps_its_binding_but_not_nested_functions() {
    for path in ["target.ts", "target.js"] {
        assert_seeds(
            path,
            "const f = () => { function inner() {} };\nfunction top() {}",
            &["f", "top"],
        );
    }
}

#[test]
fn invoked_arrow_does_not_seed_nested_functions() {
    assert_seeds(
        "target.ts",
        "(() => { function inner() {} })();\nfunction top() {}",
        &["top"],
    );
}

#[test]
fn invoked_function_expression_does_not_seed_nested_functions() {
    assert_seeds(
        "target.js",
        "(function () { function inner() {} })();\nfunction top() {}",
        &["top"],
    );
}

#[test]
fn bare_block_does_not_seed_nested_functions() {
    assert_seeds(
        "target.ts",
        "{ function inner() {} }\nfunction top() {}",
        &["top"],
    );
}

#[test]
fn rust_anonymous_constant_does_not_seed_its_block_items() {
    assert_seeds(
        "target.rs",
        "const _: () = { fn helper() {} };\nfn top() {}",
        &["top"],
    );
}

#[test]
fn rust_closure_does_not_seed_its_block_items() {
    assert_seeds(
        "target.rs",
        "const F: fn() = || { fn helper() {} };\nfn top() {}",
        &["F", "top"],
    );
}

#[test]
fn go_function_literal_does_not_seed_its_local_types() {
    assert_seeds(
        "target.go",
        "package p\nvar f = func() { type t struct{} }\nfunc top() {}",
        &["f", "top"],
    );
}

#[test]
fn typescript_namespace_does_not_seed_its_members() {
    assert_seeds(
        "target.ts",
        "namespace N { export function inner() {} }\nfunction top() {}",
        &["top"],
    );
}

#[test]
fn switch_body_does_not_seed_nested_functions() {
    assert_seeds(
        "target.ts",
        "switch (x) { case 0: function inner() {} }\nfunction top() {}",
        &["top"],
    );
}

#[test]
fn object_literal_does_not_seed_its_methods() {
    assert_seeds(
        "target.ts",
        "run({ inner() {} });\nfunction top() {}",
        &["top"],
    );
}

#[test]
fn python_module_level_blocks_keep_their_functions_as_seeds() {
    // A def under a module-level if, try or with is a module global.
    assert_seeds(
        "target.py",
        "if enabled:\n    def inner(): pass\ntry:\n    def guarded(): pass\nexcept ImportError:\n    pass\ndef top(): pass",
        &["guarded", "inner", "top"],
    );
    assert_seeds(
        "target.py",
        "if enabled:\n    def outer():\n        def nested(): pass\n",
        &["outer"],
    );
}

#[test]
fn seed_scan_carries_the_stamp_and_byte_count_of_the_read() {
    let text = "export const View = () => <div />;\nexport const After = 1;\n";
    let scan = scan("target.tsx", text);
    assert_eq!(
        scan.stamp,
        Stamp {
            len: text.len(),
            digest: digest(text)
        }
    );
    let (set, loss) = scan.select();
    assert_eq!(loss.scan_state(), SeedScanState::Verified);
    assert_eq!(set.iter().collect::<Vec<_>>(), ["After", "View"]);
}

#[test]
fn seed_scan_refuses_input_above_the_per_file_parse_cap() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("target.rs"), " ".repeat(PER_FILE_PARSE_CAP)).unwrap();
    let source = open(dir.path());
    let index = source.target("target.rs").unwrap();
    assert_eq!(seeds(&source, index).unwrap().stamp.len, PER_FILE_PARSE_CAP);
    fs::write(
        dir.path().join("target.rs"),
        " ".repeat(PER_FILE_PARSE_CAP + 1),
    )
    .unwrap();
    assert_eq!(
        seeds(&source, index).unwrap_err(),
        TargetMiss::Parse(Unlabelled::ParseCap)
    );
}

#[test]
fn seed_scan_keeps_the_contained_read_reason() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("target.rs");
    fs::write(&path, b"fn present() {}\n").unwrap();
    let source = open(dir.path());
    let index = source.target("target.rs").unwrap();
    for (bytes, reason) in [
        (&b"\0"[..], LeftOut::Binary),
        (&b"\xff"[..], LeftOut::NotUtf8),
    ] {
        fs::write(&path, bytes).unwrap();
        assert_eq!(seeds(&source, index).unwrap_err(), TargetMiss::Read(reason));
    }
    fs::remove_file(&path).unwrap();
    assert_eq!(
        seeds(&source, index).unwrap_err(),
        TargetMiss::Read(LeftOut::Vanished)
    );
    #[cfg(unix)]
    {
        fs::write(dir.path().join("replacement.rs"), b"fn replacement() {}\n").unwrap();
        std::os::unix::fs::symlink("replacement.rs", &path).unwrap();
        assert_eq!(
            seeds(&source, index).unwrap_err(),
            TargetMiss::Read(LeftOut::Symlink)
        );
    }
}

#[test]
fn a_syntax_error_with_no_names_is_partial_not_verified() {
    let scan = scan("target.rs", "fn (");
    let (set, loss) = scan.select();
    assert_eq!(loss.scan_state(), SeedScanState::Partial);
    assert_eq!(set.iter().count(), 0);
    assert!(loss.syntax_error);
    assert!(!loss.truncated);
}

#[test]
fn a_truncated_scan_keeps_partial_names_and_loss() {
    let text = format!(
        "fn first() {{ {}work();{} }}",
        "{".repeat(510),
        "}".repeat(510)
    );
    let scan = scan("target.rs", &text);
    let (set, loss) = scan.select();
    assert_eq!(loss.scan_state(), SeedScanState::Partial);
    assert_eq!(set.iter().collect::<Vec<_>>(), ["first"]);
    assert!(loss.truncated);
    assert!(!loss.syntax_error);
}

#[test]
fn a_truncated_scan_with_no_names_is_partial_not_verified() {
    let text = format!(
        "export default function () {{ {}work();{} }}",
        "{".repeat(510),
        "}".repeat(510),
    );
    let (set, loss) = scan("target.ts", &text).select();
    assert_eq!(set.iter().count(), 0);
    assert_eq!(loss.scan_state(), SeedScanState::Partial);
    assert!(loss.truncated);
    assert!(!loss.syntax_error);
}

#[test]
fn an_all_long_target_counts_each_dropped_name_and_is_partial() {
    let name = "é".repeat(MAX_NAME_BYTES / 2) + "a";
    let scan = scan(
        "target.rs",
        &format!("fn {name}() {{}}\nfn {name}() {{}}\n"),
    );
    let (set, loss) = scan.select();
    assert_eq!(loss.scan_state(), SeedScanState::Partial);
    assert_eq!(set.iter().count(), 0);
    assert_eq!((loss.demand, loss.kept, loss.cut, loss.long), (0, 0, 0, 2));
}

#[test]
fn seed_bound_cuts_the_last_distinct_name_in_byte_order() {
    let text = (0..=MAX_SEEDS)
        .rev()
        .map(|n| format!("fn a{n:04}() {{}}\n"))
        .collect::<String>();
    let scan = scan("target.rs", &text);
    let (set, loss) = scan.select();
    assert_eq!(loss.scan_state(), SeedScanState::Verified);
    let expected = (0..MAX_SEEDS)
        .map(|n| format!("a{n:04}"))
        .collect::<Vec<_>>();
    assert_eq!(set.iter().collect::<Vec<_>>(), expected);
    assert_eq!(
        (loss.demand, loss.kept, loss.cut, loss.long),
        (MAX_SEEDS + 1, MAX_SEEDS, 1, 0)
    );
}

#[test]
fn too_long_a_query_is_an_error_not_an_empty_seed_set() {
    let name = "x".repeat(MAX_NAME_BYTES + 1);
    assert_eq!(
        SeedSet::from_query(&name)
            .err()
            .as_ref()
            .map(UsageError::message),
        Some(format!("NAME exceeds the {MAX_NAME_BYTES}-byte limit").as_str())
    );
}
