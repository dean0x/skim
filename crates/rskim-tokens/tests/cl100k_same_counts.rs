#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The `cl100k_base` counter gives the count of `tiktoken-rs` for each text, and
//! needs no quadratic time for a long line.

use std::{
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

use proptest::prelude::*;
use rskim_tokens::{Counter, Encoding};
use sha2::{Digest, Sha256};
use tiktoken_rs::CoreBPE;

static OURS: LazyLock<Counter> = LazyLock::new(|| Counter::new(Encoding::Cl100k).unwrap());
static REFERENCE: LazyLock<CoreBPE> = LazyLock::new(|| tiktoken_rs::cl100k_base().unwrap());

/// Compare the two counts, and name the text by `label` if they differ.
fn assert_same(label: &str, text: &str) {
    let reference = REFERENCE.encode_with_special_tokens(text).len();
    assert_eq!(OURS.count(text), reference, "count of {label}");
}

/// The word list is the published file: the checksum is the one that OpenAI gives in
/// `tiktoken_ext/openai_public.py`. So each word has its right rank.
#[test]
fn word_list_is_the_published_file() {
    let list = include_bytes!("../vocab/cl100k_base.tiktoken");
    assert_eq!(
        format!("{:x}", Sha256::digest(list)),
        "223921b76ee99bde995b7ff738513eef100fb51d18c93597a113bcffe865b2a7"
    );
}

/// Each word that is valid UTF-8 alone has the count of the reference.
#[test]
fn each_word_has_the_same_count() {
    let list = include_str!("../vocab/cl100k_base.tiktoken");
    let bpe = &*REFERENCE;
    let mut words = 0;
    for (rank, line) in (0_u32..).zip(list.lines()) {
        if let Ok(word) = bpe.decode(vec![rank]) {
            assert_same(line, &word);
        }
        words += 1;
    }
    assert_eq!(words, 100_256);
}

#[test]
fn files_of_this_repository_have_the_same_count() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut folders = vec![root.join("crates"), root.join("docs"), root.join("tests")];
    let mut files = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            // Another test can delete its own file at this moment: skip it.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
            } else if meta.is_file() && meta.len() <= 64 * 1024 {
                let Ok(bytes) = std::fs::read(entry.path()) else {
                    continue;
                };
                // Broken UTF-8 gets replacement characters, as in skim.
                let text = String::from_utf8_lossy(&bytes);
                assert_same(&entry.path().display().to_string(), &text);
                files += 1;
            }
        }
    }
    // The published crate has no folders around it, but the repository has.
    assert!(files > 500 || !root.join("Cargo.lock").exists(), "{files}");
}

#[test]
fn hard_texts_have_the_same_count() {
    let texts = [
        "",
        " ",
        "\n",
        "\r\n\r\n  \t\n",
        "a  b   c    \n\n\n   d",
        "it's IT'S we'll WE'LL ſ'ſ don'T",
        "👩‍👩‍👧‍👦 🏳️‍🌈 👍🏽 🇮🇱🇯🇵 e\u{301} \u{200b}\u{feff}",
        "שלום עולם, זה טקסט בעברית: בְּרֵאשִׁית 123",
        "你好，世界。这是一个没有空格的很长的句子，用来检查计数。日本語テスト 한국어",
        "١٢٣٤٥ ⅷ Ⅻ ² ½ 1234567890",
        "\u{85}\u{a0}\u{1680}\u{2003}\u{2028}\u{2029}\u{202f}\u{3000}x",
        "\0\u{1}\u{7f}\u{1b}[31mred\u{1b}[0m",
        "<|endoftext|>",
        "text<|endoftext|>text <|fim_prefix|>a<|fim_middle|>b<|fim_suffix|>\n<|endofprompt|>",
        "<|endoftext|",
        "<<|endoftext|>> <|<|endoftext|>|> <|other|> <|ENDOFTEXT|> <|im_start|>",
        "  <|endoftext|>  \n<|endoftext|><|endoftext|>",
    ];
    for text in texts {
        assert_same(&format!("{text:?}"), text);
    }
    for unit in [
        "a", "ab", "é", "😀", "你", "ש", "=", "-+", " ", "\t", "\n", " \n", "7", "a1_",
    ] {
        for times in [2, 3, 17, 127, 128, 129, 1000, 2500] {
            let long = unit.repeat(times);
            assert_same(&format!("{times} times {unit:?}"), &long);
            assert_same(
                &format!("{times} times {unit:?}, then x"),
                &format!("{long}x"),
            );
        }
    }
    let broken = [
        b"ok \xff\xfe \xe2\x82 \xf0\x9f\x98 end\xc3".as_slice(),
        &[0x80; 300],
    ];
    for bytes in broken {
        assert_same("broken UTF-8", &String::from_utf8_lossy(bytes));
    }
}

/// Parts that touch the rules of the counter: words, spaces, marks, special tokens.
fn part() -> impl Strategy<Value = String> {
    prop_oneof![
        "\\PC{0,12}",
        "[a-zA-Z]{1,30}",
        "[ \\t\\r\\n]{1,8}",
        "[a-z_0-9(){}\\[\\];:'\"=<>|/ \\n-]{1,40}",
        "[א-ת]{1,12}",
        "[一-龥]{1,12}",
        "[😀-🙏]{1,6}",
        any::<String>(),
        proptest::collection::vec(any::<u8>(), 0..40)
            .prop_map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
        proptest::sample::select(vec![
            "<|endoftext|>",
            "<|fim_prefix|>",
            "<|endofprompt|>",
            "<|",
            "|>",
            "'ll",
            "'S",
        ])
        .prop_map(str::to_owned),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 3000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]
    #[test]
    fn random_texts_have_the_same_count(parts in proptest::collection::vec(part(), 0..12)) {
        let text = parts.concat();
        prop_assert_eq!(
            OURS.count(&text),
            REFERENCE.encode_with_special_tokens(&text).len(),
            "count of {:?}", text
        );
    }
}

/// The reference needs quadratic time for a long piece, and it panics on 1 MB. So
/// this compares with its count of one part of the line. The longest line takes
/// 2 to 3 seconds without optimisation, and the limit is far above that.
#[test]
fn one_long_line_needs_no_quadratic_time() {
    // 1 MB of one letter, and 128 KB of each other sign.
    for (sign, parts) in [
        ("a", 256),
        ("=", 32),
        (" ", 32),
        ("\n", 32),
        ("😀", 32),
        ("<|", 32),
        ("<|endoftext|>", 32),
    ] {
        let short = sign.repeat(4096 / sign.len());
        let expected = parts * REFERENCE.encode_with_special_tokens(&short).len();
        // A last letter also covers the space that belongs to the next word.
        for (end, more) in [("", 0), ("x", 3)] {
            let text = short.repeat(parts) + end;
            let start = Instant::now();
            let tokens = OURS.count(&text);
            let time = start.elapsed();
            eprintln!("{sign:?} then {end:?}: {tokens} tokens, {expected} expected, {time:?}");
            assert!(tokens.abs_diff(expected) <= more, "{sign:?}: {tokens}");
            assert!(time < Duration::from_secs(20), "{sign:?}: {time:?}");
        }
    }
}
