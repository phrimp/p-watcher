//! The decision engine (pipeline spec, "Decision engine"): known rules first, the fallback
//! chain when none fits.
//!
//! - [`RuleSet::decide`] routes an item to the active rules of its task, most specific scope
//!   first (source, platform, global), then the most confident; the first whose confidence
//!   reaches the task's threshold and that matches and extracts answers it.
//! - [`signature`]: the item's form (source id + the first words of its folded text with
//!   URLs, numbers and place names masked), which groups examples and, later, rules.
//! - The fallback chain (rules → LLM from slice 2.6 → human review) is run by the stage
//!   that uses the engine; here it is "no rule decided".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::admin::AdminName;
use crate::config::{ConfigFileError, decode_yaml};
use crate::normalize::fold;
use crate::rules::{CompiledRule, Rule, RuleError};
use crate::understanding::Understanding;

pub use crate::rules::RuleInput as UnderstandInput;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    version: u32,
    tasks: BTreeMap<String, TaskSettings>,
    signature: SignatureFile,
    learning: Learning,
}

/// The learning loop's numbers (pipeline spec, "Learner" and "Validator").
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Learning {
    pub min_examples: usize,
    pub shadow_items: i64,
    pub shadow_agreement: f64,
    pub audit_rate: f64,
    pub audit_rate_first_week: f64,
    pub demote_below: f64,
    pub demote_after_audits: i64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TaskSettings {
    threshold: f64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SignatureFile {
    words: usize,
    places: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

#[derive(Debug)]
pub struct EngineSettings {
    pub learning: Learning,
    thresholds: BTreeMap<String, f64>,
    signature_words: usize,
    places: Option<Regex>,
}

// A failure here is a bug in a literal, caught by every test run.
#[allow(clippy::expect_used)]
static URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https?://\S+|www\.\S+").expect("built-in pattern"));
#[allow(clippy::expect_used)]
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d+(?:[.,:/h-]\d+)*").expect("built-in pattern"));
#[allow(clippy::expect_used)]
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[a-z]+>|[\p{L}\p{N}]+").expect("built-in pattern"));

impl EngineSettings {
    pub fn from_file(path: &Path) -> Result<EngineSettings, SettingsError> {
        let bytes = std::fs::read(path).map_err(|source| SettingsError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let file: SettingsFile = decode_yaml(path, bytes)?;
        let invalid = |problem: String| SettingsError::Invalid {
            path: path.to_path_buf(),
            problem,
        };
        if file.version != 1 {
            return Err(invalid("version must be 1".into()));
        }
        if file.signature.words == 0 {
            return Err(invalid("signature.words must be at least 1".into()));
        }
        let l = file.learning;
        let shares = [
            l.shadow_agreement,
            l.audit_rate,
            l.audit_rate_first_week,
            l.demote_below,
        ];
        if l.min_examples < 2
            || l.shadow_items < 1
            || l.demote_after_audits < 1
            || shares.iter().any(|s| !(0.0..=1.0).contains(s))
        {
            return Err(invalid(
                "learning: min_examples >= 2, shadow_items and demote_after_audits >= 1, shares between 0 and 1".into(),
            ));
        }
        let mut thresholds = BTreeMap::new();
        for (task, settings) in file.tasks {
            if !(0.0..=1.0).contains(&settings.threshold) {
                return Err(invalid(format!("tasks.{task}.threshold must be between 0 and 1")));
            }
            thresholds.insert(task, settings.threshold);
        }
        let mut places: Vec<String> = file.signature.places.iter().map(|p| fold(p.trim())).collect();
        places.retain(|p| !p.is_empty());
        // Longest first, so "thanh pho ho chi minh" wins over any shorter name inside it.
        places.sort_by_key(|p| std::cmp::Reverse(p.len()));
        let places = if places.is_empty() {
            None
        } else {
            let alternation: Vec<String> = places.iter().map(|p| regex::escape(p)).collect();
            Some(
                Regex::new(&format!(r"\b(?:{})\b", alternation.join("|")))
                    .map_err(|err| invalid(format!("signature.places: {err}")))?,
            )
        };
        Ok(EngineSettings {
            learning: file.learning,
            thresholds,
            signature_words: file.signature.words,
            places,
        })
    }

    /// The task's threshold, if the settings name the task.
    pub fn threshold(&self, task: &str) -> Option<f64> {
        self.thresholds.get(task).copied()
    }
}

/// The item's form: `<source id>|<first words>`, with URLs, numbers and place names masked.
pub fn signature(
    settings: &EngineSettings,
    source_id: &str,
    folded_text: &str,
    admin_names: &[AdminName],
) -> String {
    let mut masked = URL.replace_all(folded_text, " <url> ").into_owned();
    // The city's administrative names, as the normalizer found them: whole words, longest
    // first ("quận 1" is not inside "quận 15").
    let mut phrases: Vec<String> = admin_names
        .iter()
        .map(|a| regex::escape(&fold(&a.phrase)))
        .collect();
    phrases.sort_by_key(|p| std::cmp::Reverse(p.len()));
    phrases.dedup();
    if !phrases.is_empty() {
        match Regex::new(&format!(r"\b(?:{})\b", phrases.join("|"))) {
            Ok(admin) => masked = admin.replace_all(&masked, " <place> ").into_owned(),
            // Escaped literals always compile; were it to fail, the names would stay unmasked,
            // which only makes the signature more specific. Logged so it can't go unseen.
            Err(err) => tracing::error!(%err, "cannot mask administrative names in a signature"),
        }
    }
    if let Some(places) = &settings.places {
        masked = places.replace_all(&masked, " <place> ").into_owned();
    }
    masked = NUMBER.replace_all(&masked, " <n> ").into_owned();
    let words: Vec<&str> = TOKEN
        .find_iter(&masked)
        .map(|m| m.as_str())
        .take(settings.signature_words)
        .collect();
    format!("{source_id}|{}", words.join(" "))
}

/// A rule's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub rule_id: String,
    pub rule_version: i32,
    pub confidence: f64,
    pub output: Understanding,
}

/// The active rules of one task, in routing order.
#[derive(Debug)]
pub struct RuleSet {
    rules: Vec<CompiledRule>,
    threshold: f64,
    /// The task's shadow rules: tried next to the fallback, never deciding.
    pub shadow: Vec<CompiledRule>,
}

impl RuleSet {
    pub fn new(rules: Vec<Rule>, threshold: f64) -> Result<RuleSet, RuleError> {
        let compiled = rules
            .iter()
            .map(CompiledRule::compile)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RuleSet::ordered(compiled, threshold))
    }

    /// Like [`RuleSet::new`], but a rule that doesn't compile is left out and returned, so
    /// one bad stored rule doesn't stop the others.
    pub fn lenient(rules: Vec<Rule>, threshold: f64) -> (RuleSet, Vec<RuleError>) {
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for rule in &rules {
            match CompiledRule::compile(rule) {
                Ok(compiled) => good.push(compiled),
                Err(err) => bad.push(err),
            }
        }
        (RuleSet::ordered(good, threshold), bad)
    }

    fn ordered(mut rules: Vec<CompiledRule>, threshold: f64) -> RuleSet {
        rules.sort_by(|a, b| {
            a.rank()
                .cmp(&b.rank())
                .then(b.confidence.total_cmp(&a.confidence))
                .then(a.id.cmp(&b.id))
        });
        RuleSet {
            rules,
            threshold,
            shadow: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn decide(&self, input: &UnderstandInput<'_>) -> Option<Decision> {
        self.rules
            .iter()
            .filter(|rule| rule.confidence >= self.threshold && rule.covers(input))
            .find_map(|rule| {
                rule.apply(input).map(|output| Decision {
                    rule_id: rule.id.clone(),
                    rule_version: rule.version,
                    confidence: rule.confidence,
                    output,
                })
            })
    }
}
