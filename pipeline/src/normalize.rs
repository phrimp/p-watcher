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
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::admin::{AdminError, AdminName, AdminUnits, Expect};
use crate::config::{ConfigFileError, decode_yaml, settings_hash};

/// 2: phones written `84…` or with hyphens, and an email's name is no phone (categories
/// slice K.2). 3: mobiles grouped any way after their first three digits, and North
/// American numbers.
pub const CODE_VERSION: &str = "normalize-3";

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
    #[error(transparent)]
    File(#[from] ConfigFileError),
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
/// Mobiles (03/05/07/08/09 + 8 digits, or +84 or 84 + 9 digits), 02x landlines (11 digits),
/// 1800/1900 hotlines, and North American numbers (778-555-0100, 604.555.0101). A mobile's
/// first three digits are written together (091, 0912, 09123); after them a single space,
/// dot or hyphen may come between any two digits, as people group numbers on social media
/// (0912 345 678, 033 4230 831, 0344 31 31 63, 0906 0906 98, 09333.22232, 0325.5252.86,
/// +84 912 345 678). A date (07-11-2026 09:30, 08.11.2026, 05 12 2026) has a separator
/// after its second digit, so it is no phone; nor is an amount (035 000 000: nine digits).
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"\b0[35789]\d(?:[ .-]?\d){7}\b",
        r"|(?:\+84[ .-]?|\b84)[35789]\d(?:[ .-]?\d){7}\b",
        r"|\b02\d(?:\d{8}|[ .-]\d{4}[ .-]\d{4}|\d[ .-]\d{3}[ .-]\d{4}|\d[ .-]\d{7})\b",
        r"|\b1[89]00(?:[ .]?\d){4,6}\b",
        r"|\b[2-9]\d{2}[.-]\d{3}[.-]\d{4}\b",
    ))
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
        let file: ConfigFile = decode_yaml(path, bytes)?;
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
        let admin_path = path
            .parent()
            .unwrap_or(Path::new("."))
            .join(&file.admin_units.file);
        let admin = AdminUnits::load(&admin_path, &file.admin_units.expect)?;
        // The settings as parsed (comments and layout don't count) and the table.
        let hash = settings_hash(path, &file, &[&admin.bytes])?;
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
        // An email named with a phone number (0900…@gmail.com) is no phone.
        if PHONE.is_match(&EMAIL.replace_all(&display_text, " ")) {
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

// A failure here is a bug in a literal, caught by every test run.
#[allow(clippy::expect_used)]
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+").expect("built-in pattern"));

/// The text with phone numbers, licence plates and emails masked by numbered tokens
/// (`[số điện thoại 1]`, `[biển số 1]`, `[email 1]`): what may leave for an outside service
/// (the LLM). One text on its own; [`Masker`] masks several texts of one item with one set
/// of tokens. The same patterns as the normalizer's flags.
pub fn mask_personal(text: &str) -> String {
    Masker::default().mask(text)
}

/// The text with phone numbers, licence plates and emails replaced by plain placeholders
/// (`[số điện thoại]`, `[biển số]`, `[email]`): for what is published, where a numbered
/// token would mean nothing to a reader.
pub fn scrub_personal(text: &str) -> String {
    // A numbered token an answer echoes back says nothing to a reader either.
    let masked = NUMBERED_TOKEN.replace_all(text, "[$1]");
    let masked = EMAIL.replace_all(&masked, "[email]");
    let masked = PHONE.replace_all(&masked, "[số điện thoại]");
    PLATE.replace_all(&masked, "[biển số]").into_owned()
}

/// A link in a text: `http(s)://…`, `www.…`, or a short link to a contact (`zalo.me/…`,
/// `t.me/…`, `m.me/…`, `fb.com/…`, `bit.ly/…`) written without its scheme.
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?i)\b(?:https?://|www\.)[^\s<>()\[\]]+|\b(?:zalo\.me|t\.me|m\.me|fb\.com|fb\.me|bit\.ly)/[^\s<>()\[\]]*",
    )
});
/// A handle: `@name` at the start of a word (not inside an email, which is masked).
static HANDLE: LazyLock<Regex> = LazyLock::new(|| compile(r"(?:^|[\s(,;:])(@[\w.]{2,})"));

/// The first link or `@handle` in a text (a listing's summary must have none).
pub fn link_or_handle(text: &str) -> Option<String> {
    LINK.find(text).map(|m| m.as_str().to_string()).or_else(|| {
        HANDLE
            .captures(text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    })
}

/// [`scrub_personal`], and for the summary of an item outside news (a listing, something
/// to go to) also its links and `@handles` removed: readers reach a seller through the
/// source post's link only. The second line of defence after the answer's own check.
pub fn scrub_listing(text: &str) -> String {
    let text = scrub_personal(text);
    // A link's trailing punctuation is the sentence's: kept.
    let text = LINK.replace_all(&text, |caps: &regex::Captures<'_>| {
        let link = &caps[0];
        link[link.trim_end_matches(['.', ',', ';', ':', '!', '?']).len()..].to_string()
    });
    let text = HANDLE.replace_all(&text, |caps: &regex::Captures<'_>| {
        // Keep what came before the handle (a space, a bracket) and its trailing full stop.
        let whole = &caps[0];
        let handle = &caps[1];
        let kept = &handle[handle.trim_end_matches('.').len()..];
        format!("{}{kept}", &whole[..whole.len() - handle.len()])
    });
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // No space left before punctuation where something was taken out.
    [" ,", " .", " ;", " :", " !", " ?"]
        .iter()
        .fold(text, |text, gap| text.replace(gap, &gap[1..]))
}

/// A contact token the masker writes.
static NUMBERED_TOKEN: LazyLock<Regex> = LazyLock::new(|| compile(r"\[(số điện thoại|email|biển số) \d+\]"));
/// Text already shaped like a token (numbered or not, any case), in what an item says:
/// written with round brackets before masking, so only the masker's tokens look like tokens.
static TOKEN_SHAPED: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?i)\[((?:số điện thoại|email|biển số)(?: \d+)?)\]"));

/// The first `max_chars` characters of masked text, cut before a token the limit would
/// split (so no token is left half-written).
pub fn truncate_masked(text: &str, max_chars: usize) -> &str {
    let end = text.char_indices().nth(max_chars).map_or(text.len(), |(i, _)| i);
    let end = NUMBERED_TOKEN
        .find_iter(text)
        .find(|m| m.start() < end && end < m.end())
        .map_or(end, |m| m.start());
    &text[..end]
}

/// What a contact token stands for: token (`[số điện thoại 1]`) → value, normalised (a
/// phone as `+84…`, an email in lower case, a plate in capitals without separators). Built
/// again from the item's texts whenever it is needed, never stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenMap(std::collections::BTreeMap<String, String>);

/// No token at all: an item with nothing masked.
static NO_TOKENS: TokenMap = TokenMap(std::collections::BTreeMap::new());

impl TokenMap {
    /// The map of an item with nothing masked.
    pub fn empty() -> &'static TokenMap {
        &NO_TOKENS
    }

    /// The tokens of one kind (a token label: [`PHONE_TOKEN`], [`EMAIL_TOKEN`]) in the
    /// order the masker numbered them.
    pub fn of_kind(&self, label: &str) -> Vec<&str> {
        let prefix = format!("[{label} ");
        let mut found: Vec<(u64, &str)> = self
            .0
            .keys()
            .filter_map(|token| {
                let number = token.strip_prefix(&prefix)?.strip_suffix(']')?.parse().ok()?;
                Some((number, token.as_str()))
            })
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, token)| token).collect()
    }

    pub fn get(&self, token: &str) -> Option<&str> {
        self.0.get(token).map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Masks the texts of one item (its text, then its contexts in inbox order, each whole)
/// with numbered tokens: each kind is numbered from 1 in order of first appearance, and
/// the same value (a phone compared by its `+84` form, an email ignoring case, a plate
/// ignoring separators) gets the same token wherever it appears. Deterministic: the same
/// texts in the same order give the same tokens.
#[derive(Debug, Clone, Default)]
pub struct Masker {
    tokens: TokenMap,
    /// (kind label, normalised value) → token
    seen: std::collections::HashMap<(&'static str, String), String>,
    counts: std::collections::HashMap<&'static str, usize>,
}

/// The token labels.
pub const PHONE_TOKEN: &str = "số điện thoại";
pub const PLATE_TOKEN: &str = "biển số";
pub const EMAIL_TOKEN: &str = "email";

impl Masker {
    pub fn mask(&mut self, text: &str) -> String {
        let text = TOKEN_SHAPED.replace_all(text, "($1)");
        // Emails first: one named with a phone number (0900…@gmail.com) stays an email.
        let masked = self.replace(&EMAIL, EMAIL_TOKEN, &text, |e| e.to_lowercase());
        let masked = self.replace(&PHONE, PHONE_TOKEN, &masked, normalise_phone);
        self.replace(&PLATE, PLATE_TOKEN, &masked, normalise_plate)
    }

    pub fn tokens(&self) -> &TokenMap {
        &self.tokens
    }

    pub fn into_tokens(self) -> TokenMap {
        self.tokens
    }

    fn replace(
        &mut self,
        pattern: &Regex,
        label: &'static str,
        text: &str,
        normalise: fn(&str) -> String,
    ) -> String {
        pattern
            .replace_all(text, |caps: &regex::Captures<'_>| {
                let value = normalise(&caps[0]);
                if let Some(token) = self.seen.get(&(label, value.clone())) {
                    return token.clone();
                }
                let count = self.counts.entry(label).or_insert(0);
                *count += 1;
                let token = format!("[{label} {count}]");
                self.seen.insert((label, value.clone()), token.clone());
                self.tokens.0.insert(token.clone(), value);
                token
            })
            .into_owned()
    }
}

/// A phone number as `+84` and its digits (a 0 prefix dropped; `84…` written without the
/// plus gains it); a North American number as `+1` and its digits; a 1800/1900 hotline as
/// its digits.
pub fn normalise_phone(written: &str) -> String {
    let digits: String = written.chars().filter(char::is_ascii_digit).collect();
    if written.trim_start().starts_with('+') {
        format!("+{digits}")
    } else if let Some(rest) = digits.strip_prefix('0') {
        format!("+84{rest}")
    } else if digits.len() == 11 && digits.starts_with("84") {
        format!("+{digits}")
    } else if digits.len() == 10 && matches!(digits.as_bytes()[0], b'2'..=b'9') {
        format!("+1{digits}")
    } else {
        digits
    }
}

fn normalise_plate(written: &str) -> String {
    written
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_uppercase()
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
