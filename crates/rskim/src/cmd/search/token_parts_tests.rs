//! The sum over the parts must equal the count of the whole text.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::{MIN_STORED_BYTES, PartCounter, TokenCount, parts};

fn cl100k(text: &str) -> usize {
    crate::tokens::count_tokens(text).expect("the embedded tokenizer loads")
}

/// A small fixed generator, so that a failure repeats.
struct Seeded(u64);

impl Seeded {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).expect("31 bits fit") % limit
    }
}

#[test]
fn a_cut_is_only_at_a_newline_with_no_blank_line_after_it() {
    let cut = |text| parts(text).collect::<Vec<_>>();
    assert_eq!(cut("a\nb\n"), ["a\n", "b\n"]);
    assert_eq!(cut("a\n  b"), ["a\n", "  b"]);
    assert_eq!(cut("a\n\nb"), ["a\n\n", "b"]);
    assert_eq!(cut("a\n \t\r\nb\n"), ["a\n \t\r\n", "b\n"]);
    assert_eq!(cut("a\n\u{2003}\nb"), ["a\n\u{2003}\n", "b"]);
    assert_eq!(cut("a\n  "), ["a\n", "  "]);
    assert!(cut("").is_empty());
}

#[test]
fn the_sum_of_every_part_equals_the_count_of_the_whole_text() {
    const ATOMS: [&str; 24] = [
        "\n",
        "\n",
        "\n",
        "\r\n",
        "\r",
        " ",
        "  ",
        "\t",
        "\u{2003}",
        "\u{85}",
        "\u{2028}",
        "\u{b}",
        "a",
        "word",
        "'s",
        "'",
        "12345",
        "{};",
        "//",
        "é",
        "漢字",
        "🙂",
        "<|endoftext|>",
        "<|",
    ];
    let mut seeded = Seeded(667);
    for _ in 0..4_000 {
        let text: String = (0..=seeded.below(24))
            .map(|_| ATOMS[seeded.below(ATOMS.len())])
            .collect();
        let sum: usize = parts(&text).map(cl100k).sum();
        assert_eq!(sum, cl100k(&text), "{text:?}");
    }
}

#[test]
fn a_trial_equals_the_whole_count_with_and_without_expected_texts() {
    let long = "x1".repeat(MIN_STORED_BYTES);
    let text = format!("bodies: 2\ndef a:\n{long}\n\n\tend\ndef b:\n  {long}\r\n{long}\ntotal: 3");
    for expected in [vec![], vec![long.as_str()], vec![text.as_str(), &long]] {
        let counter = PartCounter::new(expected, cl100k);
        assert_eq!(counter.trial(&text), cl100k(&text));
        assert_eq!(counter.trial(&text), counter.whole(&text));
    }
}

#[test]
fn trials_count_each_long_line_one_time() {
    let line = |c: &str| format!("{}\n", c.repeat(MIN_STORED_BYTES));
    let (a, b) = (line("a"), line("b"));
    let long_counts = AtomicUsize::new(0);
    let counter = PartCounter::new(vec![&a, &b], |text: &str| {
        if text.len() >= MIN_STORED_BYTES {
            long_counts.fetch_add(1, Ordering::Relaxed);
        }
        text.len()
    });
    for trial in [
        format!("one\n{a}"),
        format!("two\n{a}{b}"),
        format!("{b}{a}end"),
    ] {
        assert_eq!(counter.trial(&trial), trial.len());
    }
    assert_eq!(long_counts.load(Ordering::Relaxed), 2);
}
