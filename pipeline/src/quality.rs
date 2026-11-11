//! The quality gate (pipeline spec, "Quality gate"): a normalized item is accepted with a
//! score, or quarantined with reason codes.
//!
//! Reasons:
//! - `empty`: no words at all (emoji or hashtags only); `too_short`: fewer than
//!   `min_words` words.
//! - `stale`, `future_time`: the normalizer's time flags.
//! - `ad`: at least `ad.min_signals` different ad signals (a phone number, sale words,
//!   shorthand prices, contact words, listing details, sales pitch, hiring).
//! - `spam`: any spam pattern.
//! - `out_of_scope`: the source's scope is national (sources.yaml) and the item shows no
//!   hint of the city: no scope-hint pattern, and no ward, commune or old district of the
//!   city among the normalizer's administrative names (which count only when the text
//!   names no other province or city: the same names exist elsewhere).
//!
//! An accepted item's score is 1 minus 0.25 per ad signal it shows (at most one, or it
//! would be an ad). Settings come from `config/quality.yaml`; the version carries a hash of
//! the parsed settings.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{ConfigFileError, decode_yaml, settings_hash};

pub const CODE_VERSION: &str = "gate-1";
const SIGNAL_PENALTY: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reason {
    // In name order: reason_names relies on it.
    Ad,
    Empty,
    FutureTime,
    OutOfScope,
    Spam,
    Stale,
    TooShort,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Ad => "ad",
            Reason::Empty => "empty",
            Reason::FutureTime => "future_time",
            Reason::OutOfScope => "out_of_scope",
            Reason::Spam => "spam",
            Reason::Stale => "stale",
            Reason::TooShort => "too_short",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the source covers (sources.yaml `scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    City,
    National,
}

/// What the gate reads of a normalized item.
#[derive(Debug, Clone, Copy)]
pub struct GateInput<'a> {
    pub folded_text: &'a str,
    /// The normalizer's flag names.
    pub flags: &'a [String],
    /// The normalizer found a ward, commune or old district of the city.
    pub names_city_units: bool,
    pub scope: Scope,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub accepted: bool,
    /// 0–1, accepted items only.
    pub score: Option<f64>,
    pub reasons: BTreeSet<Reason>,
    /// The ad signals seen, sorted (also on accepted items, at most one there).
    pub ad_signals: Vec<String>,
    /// The spam patterns matched, sorted.
    pub spam: Vec<String>,
}

impl Verdict {
    pub fn reason_names(&self) -> Vec<String> {
        self.reasons.iter().map(|r| r.as_str().to_string()).collect()
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    version: u32,
    min_words: usize,
    ad: AdConfig,
    spam: Vec<Named>,
    scope_hints: Vec<String>,
    elsewhere_hints: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AdConfig {
    min_signals: usize,
    phone_is_signal: bool,
    signals: Vec<Named>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Named {
    name: String,
    pattern: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("{path}: version {found} is not supported (expected 1)")]
    Version { path: PathBuf, found: u32 },
    #[error("{path}: pattern {pattern:?} is not a valid regex: {source}")]
    Pattern {
        path: PathBuf,
        pattern: String,
        source: regex::Error,
    },
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

#[derive(Debug)]
pub struct Gate {
    min_words: usize,
    min_signals: usize,
    phone_is_signal: bool,
    signals: Vec<(String, Regex)>,
    spam: Vec<(String, Regex)>,
    scope_hints: Vec<Regex>,
    elsewhere_hints: Vec<Regex>,
    version: String,
}

// A failure here is a bug in a literal, caught by every test run.
#[allow(clippy::expect_used)]
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").expect("built-in pattern"));

impl Gate {
    pub fn from_file(path: &Path) -> Result<Gate, ConfigError> {
        let bytes = std::fs::read(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Gate::from_bytes(path, bytes)
    }

    /// `path` only names the file in errors.
    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Gate, ConfigError> {
        let file: ConfigFile = decode_yaml(path, bytes)?;
        let path = path.to_path_buf();
        if file.version != 1 {
            return Err(ConfigError::Version {
                path,
                found: file.version,
            });
        }
        if file.ad.min_signals == 0 {
            return Err(ConfigError::Invalid {
                path,
                problem: "ad.min_signals must be at least 1".into(),
            });
        }
        let mut names = BTreeSet::new();
        for named in file.ad.signals.iter().chain(&file.spam) {
            if named.name.trim().is_empty() || named.name == "phone" || !names.insert(named.name.clone()) {
                return Err(ConfigError::Invalid {
                    path,
                    problem: format!(
                        "signal and spam names must be unique, non-empty and not 'phone': {:?}",
                        named.name
                    ),
                });
            }
        }
        let compile = |pattern: &str| {
            Regex::new(pattern).map_err(|source| ConfigError::Pattern {
                path: path.clone(),
                pattern: pattern.to_string(),
                source,
            })
        };
        let signals = file
            .ad
            .signals
            .iter()
            .map(|n| Ok((n.name.clone(), compile(&n.pattern)?)))
            .collect::<Result<Vec<_>, ConfigError>>()?;
        let spam = file
            .spam
            .iter()
            .map(|n| Ok((n.name.clone(), compile(&n.pattern)?)))
            .collect::<Result<Vec<_>, ConfigError>>()?;
        let scope_hints = file
            .scope_hints
            .iter()
            .map(|p| compile(p))
            .collect::<Result<Vec<_>, ConfigError>>()?;
        let elsewhere_hints = file
            .elsewhere_hints
            .iter()
            .map(|p| compile(p))
            .collect::<Result<Vec<_>, ConfigError>>()?;
        let hash = settings_hash(&path, &file, &[])?;
        Ok(Gate {
            min_words: file.min_words,
            min_signals: file.ad.min_signals,
            phone_is_signal: file.ad.phone_is_signal,
            signals,
            spam,
            scope_hints,
            elsewhere_hints,
            version: format!("{CODE_VERSION}+config-{hash}"),
        })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn assess(&self, input: &GateInput<'_>) -> Verdict {
        let folded = input.folded_text;
        let has_flag = |name: &str| input.flags.iter().any(|f| f == name);
        let mut reasons = BTreeSet::new();

        let words = WORD.find_iter(folded).count();
        if words == 0 {
            reasons.insert(Reason::Empty);
        }
        if words < self.min_words {
            reasons.insert(Reason::TooShort);
        }
        if has_flag("stale") {
            reasons.insert(Reason::Stale);
        }
        if has_flag("future_time") {
            reasons.insert(Reason::FutureTime);
        }

        let mut ad_signals: Vec<String> = self
            .signals
            .iter()
            .filter(|(_, p)| p.is_match(folded))
            .map(|(n, _)| n.clone())
            .collect();
        if self.phone_is_signal && has_flag("phone_number") {
            ad_signals.push("phone".to_string());
        }
        ad_signals.sort();
        if ad_signals.len() >= self.min_signals {
            reasons.insert(Reason::Ad);
        }

        let mut spam: Vec<String> = self
            .spam
            .iter()
            .filter(|(_, p)| p.is_match(folded))
            .map(|(n, _)| n.clone())
            .collect();
        spam.sort();
        if !spam.is_empty() {
            reasons.insert(Reason::Spam);
        }

        // A ward or commune name counts as a city hint only when the text names no other
        // province or city: the same names exist elsewhere (phường Phú Lợi in Cần Thơ).
        let names_count = input.names_city_units && !self.elsewhere_hints.iter().any(|p| p.is_match(folded));
        if input.scope == Scope::National
            && !names_count
            && !self.scope_hints.iter().any(|p| p.is_match(folded))
        {
            reasons.insert(Reason::OutOfScope);
        }

        let accepted = reasons.is_empty();
        let score = accepted.then(|| (1.0 - SIGNAL_PENALTY * ad_signals.len() as f64).clamp(0.0, 1.0));
        Verdict {
            accepted,
            score,
            reasons,
            ad_signals,
            spam,
        }
    }
}
