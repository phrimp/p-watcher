//! The normalizer (pipeline spec, "Normalizer"): one inbox item's title and text become
//! the standard text every later stage reads.
//!
//! - `display_text`: title and text (joined by a blank line), emoji and hashtags taken
//!   out, whitespace tidied; the wording is the source's.
//! - `expanded_text`: display text with abbreviations (config `expansions`, in order) and
//!   teencode (config `teencode`, whole words) written out.
//! - `folded_text`: expanded text in lower case without accents (`đ` → `d`).
//! - `hashtags`, `emojis`: what was taken out, in order of appearance.
//! - `admin_names`: the administrative phrases in the expanded text, each with the new and
//!   old units it may name ([`crate::admin`]).
//! - flags: `future_time`, `stale`, `phone_number`, `licence_plate`, `very_short`,
//!   `not_vietnamese`.
//!
//! The settings come from `config/normalizer.yaml` and the administrative-unit table it
//! names; the stage version carries a hash of both, so a change to either shows in every
//! item's lineage.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::admin::{AdminError, AdminName, AdminUnits, Expect};

pub const CODE_VERSION: &str = "normalize-1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Flag {
    // In name order: flag_names relies on it.
    FutureTime,
    LicencePlate,
    NotVietnamese,
    PhoneNumber,
    Stale,
    VeryShort,
}

impl Flag {
    pub const ALL: [Flag; 6] = [
        Flag::FutureTime,
        Flag::LicencePlate,
        Flag::NotVietnamese,
        Flag::PhoneNumber,
        Flag::Stale,
        Flag::VeryShort,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Flag::FutureTime => "future_time",
            Flag::LicencePlate => "licence_plate",
            Flag::NotVietnamese => "not_vietnamese",
            Flag::PhoneNumber => "phone_number",
            Flag::Stale => "stale",
            Flag::VeryShort => "very_short",
        }
    }
}

impl fmt::Display for Flag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the normalizer reads of an inbox item.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub title: Option<&'a str>,
    pub text: Option<&'a str>,
    pub published_at: Option<DateTime<Utc>>,
    pub fetched_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Normalized {
    pub display_text: String,
    pub expanded_text: String,
    pub folded_text: String,
    pub hashtags: Vec<String>,
    pub emojis: Vec<String>,
    pub admin_names: Vec<AdminName>,
    pub flags: BTreeSet<Flag>,
}

impl Normalized {
    /// The flags' names, sorted (the variants are declared in name order; a test checks it).
    pub fn flag_names(&self) -> Vec<String> {
        self.flags.iter().map(|f| f.as_str().to_string()).collect()
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    version: u32,
    min_words: usize,
    future_tolerance_minutes: i64,
    stale_after_hours: i64,
    admin_units: AdminConfig,
    expansions: Vec<ExpansionEntry>,
    teencode: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AdminConfig {
    /// Relative to the config file's folder.
    file: PathBuf,
    expect: Expect,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExpansionEntry {
    pattern: String,
    replace: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<serde_saphyr::Error>,
    },
    #[error("{path}: version {found} is not supported (expected 1)")]
    Version { path: PathBuf, found: u32 },
    #[error("{path}: expansion pattern {pattern:?} is not a valid regex: {source}")]
    Pattern {
        path: PathBuf,
        pattern: String,
        source: regex::Error,
    },
    #[error("{path}: teencode word {word:?} must be one word with no spaces")]
    TeencodeWord { path: PathBuf, word: String },
    #[error("{path}: {field} must not be negative")]
    Negative { path: PathBuf, field: &'static str },
    #[error("{path}: not UTF-8: {source}")]
    NotUtf8 {
        path: PathBuf,
        source: std::string::FromUtf8Error,
    },
    #[error("{path}: cannot encode the settings for the stage version: {source}")]
    Encode {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error(transparent)]
    AdminUnits(#[from] AdminError),
}

#[derive(Debug)]
struct Expansion {
    pattern: Regex,
    replace: String,
}

#[derive(Debug)]
pub struct Normalizer {
    min_words: usize,
    future_tolerance: Duration,
    stale_after: Duration,
    expansions: Vec<Expansion>,
    teencode: std::collections::HashMap<String, String>,
    teencode_words: Option<Regex>,
    admin: AdminUnits,
    version: String,
}

// Patterns compiled once. A failure here is a bug in a literal, caught by every test run.
#[allow(clippy::expect_used)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in pattern must compile")
}

/// Emoji clusters: a flag (two regional indicators), or a pictograph with its variation
/// selector, skin tone and zero-width-joined parts.
static EMOJI: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"\p{Regional_Indicator}{2}|\p{Extended_Pictographic}(?:\x{FE0F}|\p{Emoji_Modifier}|\x{200D}\p{Extended_Pictographic}\x{FE0F}?)*",
    )
});
/// A hashtag starts a word (text start, after a space or opening punctuation, so not a
/// URL fragment or an `&#8211;` entity) and starts with a letter (so not "#1").
static HASHTAG: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"(^|[\s(\[{"'“‘,;:!?.])#(\p{L}[\p{L}\p{N}_]*)"#));
/// Leftover variation selectors and joiners once the emoji are out.
static EMOJI_DEBRIS: LazyLock<Regex> = LazyLock::new(|| compile(r"[\x{FE0F}\x{200D}]"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| compile(r"[^\S\n]+"));
static BLANK_LINES: LazyLock<Regex> = LazyLock::new(|| compile(r"\n\s*\n\s*"));
/// Mobiles (03/05/07/08/09 + 8 digits, or +84 + 9 digits), 02x landlines (11 digits) and
/// 1800/1900 hotlines, with spaces or dots between digit groups.
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"(?:\+84[ .]?|\b0)[35789](?:[ .]?\d){8}\b|\b02\d(?:[ .]?\d){8}\b|\b1[89]00(?:[ .]?\d){4,6}\b")
});
/// Plates: province code, series (letter, optional letter or digit), then 3 + 2 digits, or
/// 4–5 digits; the last two may be masked with x ("74A-143.xx").
static PLATE: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\b\d{2}-?[A-Z][A-Z0-9]?[- ]?(?:\d{3}\.?[\dxX]{2}|\d{4,5})\b"));
/// Letters only Vietnamese spelling uses (with or without tone marks).
static VIETNAMESE_LETTER: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?i)[ăâđêôơưàáạảãằắặẳẵầấậẩẫèéẹẻẽềếệểễìíịỉĩòóọỏõồốộổỗờớợởỡùúụủũừứựửữỳýỵỷỹ]"));
static WORD: LazyLock<Regex> = LazyLock::new(|| compile(r"[\p{L}\p{N}]+"));

impl Normalizer {
    pub fn from_file(path: &Path) -> Result<Normalizer, ConfigError> {
        let bytes = std::fs::read(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let text = String::from_utf8(bytes).map_err(|source| ConfigError::NotUtf8 {
            path: path.to_path_buf(),
            source,
        })?;
        let file: ConfigFile = serde_saphyr::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
        if file.version != 1 {
            return Err(ConfigError::Version {
                path: path.to_path_buf(),
                found: file.version,
            });
        }
        for (field, value) in [
            ("future_tolerance_minutes", file.future_tolerance_minutes),
            ("stale_after_hours", file.stale_after_hours),
        ] {
            if value < 0 {
                return Err(ConfigError::Negative {
                    path: path.to_path_buf(),
                    field,
                });
            }
        }
        // The version hashes the settings as parsed, so comments and layout don't count.
        let canonical = serde_json::to_vec(&file).map_err(|source| ConfigError::Encode {
            path: path.to_path_buf(),
            source,
        })?;
        let mut expansions = Vec::new();
        for entry in file.expansions {
            let pattern = Regex::new(&entry.pattern).map_err(|source| ConfigError::Pattern {
                path: path.to_path_buf(),
                pattern: entry.pattern.clone(),
                source,
            })?;
            expansions.push(Expansion {
                pattern,
                replace: entry.replace,
            });
        }
        let mut teencode = std::collections::HashMap::new();
        for (word, replacement) in file.teencode {
            if word.trim().is_empty() || word.contains(char::is_whitespace) {
                return Err(ConfigError::TeencodeWord {
                    path: path.to_path_buf(),
                    word,
                });
            }
            teencode.insert(word.to_lowercase(), replacement);
        }
        let teencode_words = if teencode.is_empty() {
            None
        } else {
            let mut words: Vec<&String> = teencode.keys().collect();
            words.sort();
            let alternatives: Vec<String> = words.iter().map(|w| regex::escape(w)).collect();
            Some(compile(&format!(r"(?i)\b(?:{})\b", alternatives.join("|"))))
        };
        let admin_path = path
            .parent()
            .unwrap_or(Path::new("."))
            .join(&file.admin_units.file);
        let admin = AdminUnits::load(&admin_path, &file.admin_units.expect)?;
        let mut hasher = Sha256::new();
        hasher.update(&canonical);
        hasher.update(&admin.bytes);
        let digest = hasher.finalize();
        let hash: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
        Ok(Normalizer {
            min_words: file.min_words,
            future_tolerance: Duration::minutes(file.future_tolerance_minutes),
            stale_after: Duration::hours(file.stale_after_hours),
            expansions,
            teencode,
            teencode_words,
            admin,
            version: format!("{CODE_VERSION}+config-{hash}"),
        })
    }

    /// The stage version: code version plus a hash of the settings (as parsed) and of the
    /// administrative-unit table.
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn normalize(&self, input: &Input<'_>) -> Normalized {
        // Composed (NFC) first: Apple devices send decomposed accents, which the letter
        // classes and patterns below don't see as one letter.
        let raw: String = [input.title, input.text]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
            .nfc()
            .collect();

        let emojis: Vec<String> = EMOJI.find_iter(&raw).map(|m| m.as_str().to_string()).collect();
        let hashtags: Vec<String> = HASHTAG.captures_iter(&raw).map(|c| c[2].to_string()).collect();
        // Line by line: a line that held only emoji or hashtags goes away entirely, rather
        // than leaving an empty line that would read as a paragraph break.
        let kept: Vec<String> = raw
            .split('\n')
            .filter_map(|line| {
                let without = HASHTAG.replace_all(line, "${1} ");
                let without = EMOJI.replace_all(&without, " ");
                let without = EMOJI_DEBRIS.replace_all(&without, "").into_owned();
                (line.trim().is_empty() || !without.trim().is_empty()).then_some(without)
            })
            .collect();
        let display_text = tidy(&kept.join("\n"));

        let mut expanded = display_text.clone();
        for expansion in &self.expansions {
            expanded = expansion
                .pattern
                .replace_all(&expanded, expansion.replace.as_str())
                .into_owned();
        }
        if let Some(words) = &self.teencode_words {
            let text = expanded.clone();
            expanded = words
                .replace_all(&text, |caps: &regex::Captures<'_>| {
                    let whole = &caps[0];
                    let followed_by_dot = caps.get(0).is_some_and(|m| text[m.end()..].starts_with('.'));
                    // Teencode is typed in lower case. A capitalised word counts only at two
                    // letters or more and without a dot after it: "Ko" is, but "K" (vitamin,
                    // zone), "NG" and the initial "Ng." are not.
                    let lower = whole.to_lowercase();
                    let capitalised =
                        whole.chars().count() >= 2 && !followed_by_dot && capitalise(&lower) == whole;
                    match self.teencode.get(&lower) {
                        Some(replacement) if whole == lower => replacement.clone(),
                        Some(replacement) if capitalised => capitalise(replacement),
                        // Another casing, or (it can't happen: the pattern is built from the
                        // map's keys) a word not in the map: left as written.
                        _ => whole.to_string(),
                    }
                })
                .into_owned();
        }
        let folded_text = fold(&expanded);
        let admin_names = self.admin.find(&expanded);

        let mut flags = BTreeSet::new();
        if let Some(published) = input.published_at {
            if published > input.fetched_at + self.future_tolerance {
                flags.insert(Flag::FutureTime);
            }
            if published < input.fetched_at - self.stale_after {
                flags.insert(Flag::Stale);
            }
        }
        if PHONE.is_match(&display_text) {
            flags.insert(Flag::PhoneNumber);
        }
        if PLATE.is_match(&display_text) {
            flags.insert(Flag::LicencePlate);
        }
        let words = WORD.find_iter(&folded_text).count();
        if words < self.min_words {
            flags.insert(Flag::VeryShort);
        }
        if words >= self.min_words && !VIETNAMESE_LETTER.is_match(&display_text) {
            flags.insert(Flag::NotVietnamese);
        }

        Normalized {
            display_text,
            expanded_text: expanded,
            folded_text,
            hashtags,
            emojis,
            admin_names,
            flags,
        }
    }
}

/// Spaces collapsed within lines, paragraphs separated by one blank line, ends trimmed.
fn tidy(text: &str) -> String {
    let spaced = SPACES.replace_all(text, " ");
    let lines: Vec<&str> = spaced.lines().map(str::trim).collect();
    let joined = lines.join("\n");
    BLANK_LINES.replace_all(joined.trim(), "\n\n").into_owned()
}

/// Lower case, accents removed, `đ` → `d`.
pub fn fold(text: &str) -> String {
    text.to_lowercase()
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .map(|c| if c == 'đ' { 'd' } else { c })
        .collect()
}

fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
