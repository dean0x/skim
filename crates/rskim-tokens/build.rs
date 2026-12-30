//! Makes the lookup table of `src/cl100k.rs` from the public word list in `vocab/`.
//!
//! Output, all numbers little-endian `u32`:
//! - `words.bin`: the bytes of all words, in the order of their rank;
//! - `ends.bin`: for each rank, the end of its word in `words.bin`;
//! - `slots.bin`: the hash table. A slot has the rank plus one, or zero if it is empty;
//! - `limits.rs`: the length of the longest word.

use std::{env, error::Error, fs, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};

#[path = "src/word_hash.rs"]
mod word_hash;
use word_hash::{SLOT_COUNT, first_slot};

const WORD_LIST: &str = "vocab/cl100k_base.tiktoken";
const WORD_COUNT: usize = 100_256;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={WORD_LIST}");
    println!("cargo::rerun-if-changed=src/word_hash.rs");
    println!("cargo::rerun-if-changed=build.rs");

    let mut words = Vec::new();
    let mut ends = Vec::new();
    let mut slots = vec![0_u32; SLOT_COUNT];
    let mut longest = 0;
    for (rank, line) in fs::read_to_string(WORD_LIST)?.lines().enumerate() {
        let (word, listed_rank) = line.split_once(' ').ok_or("a line without a rank")?;
        if listed_rank.parse::<usize>()? != rank {
            return Err(format!("line {rank} has the rank {listed_rank}").into());
        }
        let word = STANDARD.decode(word)?;
        longest = longest.max(word.len());
        let mut slot = first_slot(&word);
        while slots[slot] != 0 {
            slot = (slot + 1) % SLOT_COUNT;
        }
        slots[slot] = u32::try_from(rank + 1)?;
        words.extend(word);
        ends.push(u32::try_from(words.len())?);
    }
    if ends.len() != WORD_COUNT {
        return Err(format!("{} words, not {WORD_COUNT}", ends.len()).into());
    }

    let out = env::var("OUT_DIR")?;
    let out = Path::new(&out);
    fs::write(out.join("words.bin"), words)?;
    fs::write(out.join("ends.bin"), little_endian(&ends))?;
    fs::write(out.join("slots.bin"), little_endian(&slots))?;
    fs::write(
        out.join("limits.rs"),
        format!("/// Bytes of the longest word.\nconst LONGEST_WORD: usize = {longest};\n"),
    )?;
    Ok(())
}

fn little_endian(numbers: &[u32]) -> Vec<u8> {
    numbers.iter().flat_map(|n| n.to_le_bytes()).collect()
}
