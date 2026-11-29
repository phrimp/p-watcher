//! The duplicate detector's text measure (pipeline spec, "Duplicate detector").
//!
//! A text's fingerprint is the set of its word shingles (`shingle_words` words in a row,
//! of the folded text), each hashed with 64-bit FNV-1a: stable across builds and Rust
//! releases, because fingerprints are stored. Two texts' similarity is the Jaccard index
//! of their sets. To find candidates without comparing against every recent item, a
//! fingerprint also has [`BANDS`] band hashes from a [`MINHASHES`]-value MinHash
//! signature; texts at least 0.7 alike share a band with probability about 0.99, and the
//! exact Jaccard index then decides.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{ConfigFileError, decode_yaml, settings_hash};

/// `dedupe-2` (slice K.4): a listing's or event's window runs from its latest repost; a
/// replayed item that becomes a copy leaves its story; its original's story counts reposts.
pub const CODE_VERSION: &str = "dedupe-2";
pub const MINHASHES: usize = 64;
pub const BANDS: usize = 16;
const ROWS_PER_BAND: usize = MINHASHES / BANDS;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    version: u32,
    threshold: f64,
    window_hours: i32,
    shingle_words: usize,
    min_shingles: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

/// A text's shingle hashes, sorted and unique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    shingles: Vec<u64>,
}

impl Fingerprint {
    /// From stored shingle hashes (as Postgres `bigint`s).
    pub fn from_stored(stored: &[i64]) -> Fingerprint {
        let mut shingles: Vec<u64> = stored.iter().map(|&h| h as u64).collect();
        shingles.sort_unstable();
        shingles.dedup();
        Fingerprint { shingles }
    }

    /// For storage as Postgres `bigint`s (the bits, reinterpreted).
    pub fn stored(&self) -> Vec<i64> {
        self.shingles.iter().map(|&h| h as i64).collect()
    }

    pub fn len(&self) -> usize {
        self.shingles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.shingles.is_empty()
    }

    /// The Jaccard index of the two shingle sets; 0 when either is empty.
    pub fn similarity(&self, other: &Fingerprint) -> f64 {
        if self.shingles.is_empty() || other.shingles.is_empty() {
            return 0.0;
        }
        let (mut i, mut j, mut shared) = (0, 0, 0usize);
        while i < self.shingles.len() && j < other.shingles.len() {
            match self.shingles[i].cmp(&other.shingles[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    shared += 1;
                    i += 1;
                    j += 1;
                }
            }
        }
        let union = self.shingles.len() + other.shingles.len() - shared;
        shared as f64 / union as f64
    }

    /// The band hashes (band number, hash) for candidate lookup; none when empty.
    pub fn bands(&self) -> Vec<(i16, i64)> {
        if self.shingles.is_empty() {
            return Vec::new();
        }
        let mut signature = [u64::MAX; MINHASHES];
        for &shingle in &self.shingles {
            for (n, slot) in signature.iter_mut().enumerate() {
                *slot = (*slot).min(splitmix(shingle ^ SEEDS[n]));
            }
        }
        signature
            .chunks(ROWS_PER_BAND)
            .enumerate()
            .map(|(band, rows)| {
                let bytes: Vec<u8> = rows.iter().flat_map(|v| v.to_le_bytes()).collect();
                (band as i16, fnv1a(&bytes) as i64)
            })
            .collect()
    }
}

/// The detector's settings and text measure.
#[derive(Debug)]
pub struct Deduper {
    pub threshold: f64,
    /// At most a year, so it fits Postgres' interval arithmetic as hours.
    pub window_hours: i32,
    shingle_words: usize,
    min_shingles: usize,
    version: String,
}

// A failure here is a bug in a literal, caught by every test run.
#[allow(clippy::expect_used)]
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").expect("built-in pattern"));

impl Deduper {
    pub fn from_file(path: &Path) -> Result<Deduper, ConfigError> {
        let bytes = std::fs::read(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Deduper::from_bytes(path, bytes)
    }

    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Deduper, ConfigError> {
        let file: ConfigFile = decode_yaml(path, bytes)?;
        let invalid = |problem: &str| ConfigError::Invalid {
            path: path.to_path_buf(),
            problem: problem.to_string(),
        };
        if file.version != 1 {
            return Err(invalid("version must be 1"));
        }
        if !(file.threshold > 0.0 && file.threshold <= 1.0) {
            return Err(invalid("threshold must be above 0 and at most 1"));
        }
        if !(1..=8760).contains(&file.window_hours) {
            return Err(invalid("window_hours must be 1 to 8760 (a year)"));
        }
        if file.shingle_words == 0 {
            return Err(invalid("shingle_words must be at least 1"));
        }
        if file.min_shingles == 0 {
            return Err(invalid("min_shingles must be at least 1"));
        }
        let hash = settings_hash(path, &file, &[])?;
        Ok(Deduper {
            threshold: file.threshold,
            window_hours: file.window_hours,
            shingle_words: file.shingle_words,
            min_shingles: file.min_shingles,
            version: format!("{CODE_VERSION}+config-{hash}"),
        })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn fingerprint(&self, folded_text: &str) -> Fingerprint {
        let words: Vec<&str> = WORD.find_iter(folded_text).map(|m| m.as_str()).collect();
        let mut shingles: Vec<u64> = words
            .windows(self.shingle_words)
            .map(|w| fnv1a(w.join(" ").as_bytes()))
            .collect();
        shingles.sort_unstable();
        shingles.dedup();
        Fingerprint { shingles }
    }

    /// Too few shingles to tell a copy from a coincidence: always its own story.
    pub fn too_short(&self, fingerprint: &Fingerprint) -> bool {
        fingerprint.len() < self.min_shingles
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// SplitMix64's finaliser: a fixed, well-mixing permutation of 64-bit values.
fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// One seed per MinHash function, fixed forever (stored band hashes depend on them).
static SEEDS: LazyLock<[u64; MINHASHES]> = LazyLock::new(|| {
    let mut seeds = [0u64; MINHASHES];
    let mut state = 0x6f62_7365_7276_6531; // "observe1"
    for seed in &mut seeds {
        state = splitmix(state);
        *seed = state;
    }
    seeds
});
