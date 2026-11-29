//! The quality gate (pipeline spec, "Quality gate"): a normalized item is accepted with a
//! score, accepted as flagged (a spam pattern matched: the item is filed under the pattern's
//! `flagged/*` category, and goes no further), or quarantined with reason codes.
//!
//! Reasons:
//! - `empty`: no words at all (emoji or hashtags only); `too_short`: fewer than
//!   `min_words` words.
//! - `stale`, `future_time`: the normalizer's time flags.
//! - `ad`: at least `ad.min_signals` different ad signals (a phone number, sale words,
//!   shorthand prices, contact words, listing details, sales pitch, hiring).
//! - `out_of_scope`: the source's scope is national (sources.yaml) and the item shows no
//!   hint of the city: no scope-hint pattern, and no ward, commune or old district of the
//!   city among the normalizer's administrative names (which count only when the text
//!   names no other province or city: the same names exist elsewhere).
//!
//! Flagged: an item that matches a spam pattern and has none of the reasons above but `ad`
//! (a spam item often shows ad signals; the pattern settles it). The first matching
//! pattern, in the file's order, gives the category. An item that fails another check stays
//! quarantined for it, and nothing of it is kept beyond its verdict.
//!
//! An accepted item's score is 1 minus 0.25 per ad signal it shows (at most one, or it
//! would be an ad; a flagged one may show more). With `ad.quarantine: false` (once
//! `understand/5` passes its eval) `ad` is no reason and signals lower no score: they are
//! kept in the verdict and go to understanding as a hint. Settings come from `config/quality.yaml`,
//! whose spam categories are checked against the category list (`categories.yaml` next to
//! it) when it loads; the version carries a hash of the parsed settings.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{ConfigFileError, decode_yaml, settings_hash};

/// 2: spam patterns flag instead of quarantining (categories slice K.2).
pub const CODE_VERSION: &str = "gate-2";
const SIGNAL_PENALTY: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reason {
    // In name order: reason_names relies on it.
    Ad,
    Empty,
    FutureTime,
    OutOfScope,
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
    /// Accepted, as an ordinary item or (with a `category`) as flagged.
    pub accepted: bool,
    /// Flagged: the `flagged/*` category of the first spam pattern matched…
    pub category: Option<String>,
    /// …and that pattern's name.
    pub spam_pattern: Option<String>,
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
    spam: Vec<SpamEntry>,
    scope_hints: Vec<String>,
    elsewhere_hints: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AdConfig {
    min_signals: usize,
    phone_is_signal: bool,
    /// Whether `min_signals` signals quarantine the item as `ad` (left out: yes). Switched
    /// off once `understand/5` passes its eval (categories spec, "Quality gate"); then the
    /// signals only go to understanding as a hint and lower no score. Not hashed while it
    /// is left at its default, so the gate's version is unchanged by its arrival.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    quarantine: bool,
    signals: Vec<Named>,
}

fn yes() -> bool {
    true
}

// serde's skip_serializing_if takes a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_yes(value: &bool) -> bool {
    *value
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Named {
    name: String,
    pattern: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SpamEntry {
    name: String,
    pattern: String,
    /// A `flagged/*` category of the list.
    category: String,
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
    ad_quarantines: bool,
    signals: Vec<(String, Regex)>,
    /// (name, pattern, category), in the file's order.
    spam: Vec<(String, Regex, String)>,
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
        let all_names = file
            .ad
            .signals
            .iter()
            .map(|n| &n.name)
            .chain(file.spam.iter().map(|s| &s.name));
        for name in all_names {
            if name.trim().is_empty() || name == "phone" || !names.insert(name.clone()) {
                return Err(ConfigError::Invalid {
                    path,
                    problem: format!(
                        "signal and spam names must be unique, non-empty and not 'phone': {name:?}"
                    ),
                });
            }
        }
        if !file.spam.is_empty() {
            let list = spam_categories(&path)?;
            for entry in &file.spam {
                let problem = match crate::categories::check_id(&entry.category) {
                    Err(problem) => Some(problem),
                    Ok(crate::categories::Group::Flagged) if !list.contains(&entry.category) => {
                        Some(format!("{:?} is not in the category list", entry.category))
                    }
                    Ok(crate::categories::Group::Flagged) => None,
                    Ok(_) => Some(format!("{:?} is not a flagged/* category", entry.category)),
                };
                if let Some(problem) = problem {
                    return Err(ConfigError::Invalid {
                        path,
                        problem: format!("spam pattern {:?}: category {problem}", entry.name),
                    });
                }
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
            .map(|s| Ok((s.name.clone(), compile(&s.pattern)?, s.category.clone())))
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
            ad_quarantines: file.ad.quarantine,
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

    /// The ad signals of an item's folded text and normalizer flags, sorted (as
    /// [`Gate::assess`] finds them).
    pub fn ad_signals(&self, folded_text: &str, flags: &[String]) -> Vec<String> {
        let mut ad_signals: Vec<String> = self
            .signals
            .iter()
            .filter(|(_, p)| p.is_match(folded_text))
            .map(|(n, _)| n.clone())
            .collect();
        if self.phone_is_signal && flags.iter().any(|f| f == "phone_number") {
            ad_signals.push("phone".to_string());
        }
        ad_signals.sort();
        ad_signals
    }

    /// Whether ad signals quarantine an item (`ad.quarantine`): the categories backfill
    /// (K.5) runs only once they don't.
    pub fn quarantines_ads(&self) -> bool {
        self.ad_quarantines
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

        let ad_signals = self.ad_signals(folded, input.flags);
        if self.ad_quarantines && ad_signals.len() >= self.min_signals {
            reasons.insert(Reason::Ad);
        }

        let matched: Vec<&(String, Regex, String)> =
            self.spam.iter().filter(|(_, p, _)| p.is_match(folded)).collect();
        let mut spam: Vec<String> = matched.iter().map(|(n, _, _)| n.clone()).collect();
        spam.sort();

        // A ward or commune name counts as a city hint only when the text names no other
        // province or city: the same names exist elsewhere (phường Phú Lợi in Cần Thơ).
        let names_count = input.names_city_units && !self.elsewhere_hints.iter().any(|p| p.is_match(folded));
        if input.scope == Scope::National
            && !names_count
            && !self.scope_hints.iter().any(|p| p.is_match(folded))
        {
            reasons.insert(Reason::OutOfScope);
        }

        // A spam pattern settles an item that fails no other check: ad signals don't count.
        let (category, spam_pattern) = match matched.first() {
            Some((name, _, category)) if reasons.iter().all(|r| *r == Reason::Ad) => {
                reasons.clear();
                (Some(category.clone()), Some(name.clone()))
            }
            _ => (None, None),
        };
        let accepted = reasons.is_empty();
        // With ad no longer a quarantine reason, a signal no longer lowers the score either.
        let penalty = if self.ad_quarantines { SIGNAL_PENALTY } else { 0.0 };
        let score = accepted.then(|| (1.0 - penalty * ad_signals.len() as f64).clamp(0.0, 1.0));
        Verdict {
            accepted,
            category,
            spam_pattern,
            score,
            reasons,
            ad_signals,
            spam,
        }
    }
}

/// A warning when the gate lets ads through (`ad.quarantine: false`) to an understand
/// prompt that can't file them (one that doesn't list the categories: `understand/4` or
/// older), so they land in news. `None` when the pair is sound, or the LLM is off (ads then
/// go to a person). The order is: `prompt: '5'` in llm.yaml first, then the gate's switch.
pub fn ad_switch_warning(gate: &Gate, llm: Option<&crate::llm::LlmState>) -> Option<String> {
    match llm {
        Some(crate::llm::LlmState::On(settings))
            if !gate.quarantines_ads() && !settings.lists_categories() =>
        {
            Some(format!(
                "quality.yaml lets ads through (ad.quarantine: false) but llm.yaml asks {}, which can't file them outside news: set tasks.understand.prompt: '5' (or put ad.quarantine back to true)",
                settings.understand_version()
            ))
        }
        _ => None,
    }
}

/// The category ids of `categories.yaml` next to the gate's file, which spam categories must
/// be among.
fn spam_categories(path: &Path) -> Result<Vec<String>, ConfigError> {
    let list_path = path.parent().unwrap_or(Path::new(".")).join("categories.yaml");
    let list = crate::categories::Categories::from_file(&list_path).map_err(|err| ConfigError::Invalid {
        path: path.to_path_buf(),
        problem: format!("spam categories can't be checked: {err}"),
    })?;
    Ok(list.all().iter().map(|c| c.id.clone()).collect())
}
