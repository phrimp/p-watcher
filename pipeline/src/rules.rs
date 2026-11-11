//! The rule language (pipeline spec, "Decision engine": rules are data the engine
//! interprets, never code it executes). Slice 2.5 has `template` rules for `understand`;
//! aliases and judgements come with place resolution and story assembly.
//!
//! A rule: `match` (conditions on the item), `extract` (named values from its text) and
//! `output` (the answer, filled in from the values). Patterns are Rust regex syntax, which
//! runs in linear time and has a size limit, so no rule, however written, can hang a
//! worker.
//! - match conditions, on the folded text (lower case, no accents): `regex`, `contains`
//!   (all the terms), `source` / `platform` (one of a list), `words` {min, max},
//!   `has_admin_names`, combined with `all`, `any`, `not`.
//! - extract: `regex` on the expanded text in lower case with its accents, capturing the
//!   group `v`; `split` cuts it into a list; `case: title` capitalises each word. A rule
//!   whose extraction finds nothing does not apply.
//! - output (understand): category, status, needs_location, summary, mentions; `{name}`
//!   inserts a value (a list joins with ", "); a mention is a template `{place, role,
//!   district}` or `{each: <value>, role}`, one mention per item.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::config::{ConfigFileError, decode_yaml};
use crate::understanding::{Mention, ROLES, Understanding};

/// Compiled size limit per pattern: generous for real rules, small enough that a
/// pathological one is refused instead of eating memory.
const PATTERN_SIZE_LIMIT: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub task: String,
    #[serde(default = "template_kind")]
    pub kind: String,
    pub scope: RuleScope,
    pub confidence: f64,
    #[serde(rename = "match")]
    pub matcher: Cond,
    #[serde(default)]
    pub extract: BTreeMap<String, Extract>,
    pub output: serde_json::Value,
    /// The rule store's version; not written in rule files.
    #[serde(skip)]
    pub version: i32,
}

fn template_kind() -> String {
    "template".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    Source(String),
    Platform(String),
    Global,
}

impl RuleScope {
    /// Most specific first: source, then platform, then global.
    fn rank(&self) -> u8 {
        match self {
            RuleScope::Source(_) => 0,
            RuleScope::Platform(_) => 1,
            RuleScope::Global => 2,
        }
    }

    /// (scope kind, scope value) as the rule store keeps them.
    pub fn parts(&self) -> (&'static str, Option<&str>) {
        match self {
            RuleScope::Source(s) => ("source", Some(s)),
            RuleScope::Platform(p) => ("platform", Some(p)),
            RuleScope::Global => ("global", None),
        }
    }

    pub fn from_parts(kind: &str, value: Option<String>) -> Result<RuleScope, String> {
        match (kind, value) {
            ("source", Some(v)) => Ok(RuleScope::Source(v)),
            ("platform", Some(v)) => Ok(RuleScope::Platform(v)),
            ("global", None) => Ok(RuleScope::Global),
            (kind, value) => Err(format!("scope {kind:?} with value {value:?}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Cond {
    All(Vec<Cond>),
    Any(Vec<Cond>),
    Not(Box<Cond>),
    Regex(String),
    Contains(Vec<String>),
    Source(Vec<String>),
    Platform(Vec<String>),
    Words {
        #[serde(default)]
        min: Option<usize>,
        #[serde(default)]
        max: Option<usize>,
    },
    HasAdminNames(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extract {
    pub regex: String,
    #[serde(default)]
    pub split: Option<String>,
    #[serde(default)]
    pub case: Option<Case>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Case {
    Title,
}

/// A file of hand-written rules (config/rules/*.yaml).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleFile {
    pub version: u32,
    pub rules: Vec<Rule>,
}

#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("rule {id}: {problem}")]
    Invalid { id: String, problem: String },
}

impl RuleFile {
    pub fn from_file(path: &Path) -> Result<RuleFile, RuleError> {
        let bytes = std::fs::read(path).map_err(|source| RuleError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let file: RuleFile = decode_yaml(path, bytes)?;
        if file.version != 1 {
            return Err(RuleError::Invalid {
                id: path.display().to_string(),
                problem: "version must be 1".into(),
            });
        }
        let mut ids = BTreeSet::new();
        for rule in &file.rules {
            if !ids.insert(rule.id.clone()) {
                return Err(RuleError::Invalid {
                    id: rule.id.clone(),
                    problem: "defined twice in the file".into(),
                });
            }
            CompiledRule::compile(rule)?;
        }
        Ok(file)
    }
}

/// What a rule is judged on.
#[derive(Debug, Clone, Copy)]
pub struct RuleInput<'a> {
    pub source_id: &'a str,
    pub platform: &'a str,
    pub folded_text: &'a str,
    pub expanded_text: &'a str,
    pub has_admin_names: bool,
}

#[derive(Debug)]
enum CompiledCond {
    All(Vec<CompiledCond>),
    Any(Vec<CompiledCond>),
    Not(Box<CompiledCond>),
    Regex(Regex),
    Contains(Vec<String>),
    Source(Vec<String>),
    Platform(Vec<String>),
    Words { min: Option<usize>, max: Option<usize> },
    HasAdminNames(bool),
}

#[derive(Debug)]
struct CompiledExtract {
    name: String,
    regex: Regex,
    split: Option<Regex>,
    case: Option<Case>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnderstandTemplate {
    category: String,
    status: String,
    needs_location: bool,
    summary: String,
    mentions: Vec<MentionTemplate>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MentionTemplate {
    Each(EachMention),
    One(OneMention),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EachMention {
    each: String,
    role: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OneMention {
    place: String,
    role: String,
    #[serde(default)]
    district: String,
}

#[derive(Debug)]
pub struct CompiledRule {
    pub id: String,
    pub version: i32,
    pub scope: RuleScope,
    pub confidence: f64,
    cond: CompiledCond,
    extracts: Vec<CompiledExtract>,
    template: UnderstandTemplate,
}

// A failure here is a bug in a literal, caught by every test run.
#[allow(clippy::expect_used)]
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([a-z_][a-z0-9_]*)\}").expect("built-in pattern"));
#[allow(clippy::expect_used)]
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").expect("built-in pattern"));

fn compile_pattern(id: &str, pattern: &str) -> Result<Regex, RuleError> {
    RegexBuilder::new(pattern)
        .size_limit(PATTERN_SIZE_LIMIT)
        .build()
        .map_err(|err| RuleError::Invalid {
            id: id.to_string(),
            problem: format!("pattern {pattern:?}: {err}"),
        })
}

impl CompiledRule {
    pub fn compile(rule: &Rule) -> Result<CompiledRule, RuleError> {
        let invalid = |problem: String| RuleError::Invalid {
            id: rule.id.clone(),
            problem,
        };
        if rule.id.trim().is_empty() {
            return Err(invalid("the id must not be blank".into()));
        }
        if rule.task != "understand" || rule.kind != "template" {
            return Err(invalid(format!(
                "only understand templates exist so far, not {} {}",
                rule.task, rule.kind
            )));
        }
        if !(0.0..=1.0).contains(&rule.confidence) {
            return Err(invalid(format!(
                "confidence {} is not between 0 and 1",
                rule.confidence
            )));
        }
        let cond = compile_cond(&rule.id, &rule.matcher)?;
        let mut extracts = Vec::new();
        for (name, extract) in &rule.extract {
            let regex = compile_pattern(&rule.id, &extract.regex)?;
            if !regex.capture_names().any(|n| n == Some("v")) {
                return Err(invalid(format!(
                    "extract {name}: the pattern needs a group named v"
                )));
            }
            let split = extract
                .split
                .as_deref()
                .map(|p| compile_pattern(&rule.id, p))
                .transpose()?;
            extracts.push(CompiledExtract {
                name: name.clone(),
                regex,
                split,
                case: extract.case,
            });
        }
        let template: UnderstandTemplate =
            serde_json::from_value(rule.output.clone()).map_err(|err| invalid(format!("output: {err}")))?;
        let names: BTreeSet<&str> = rule.extract.keys().map(String::as_str).collect();
        let check_text = |text: &str| -> Result<(), RuleError> {
            for caps in PLACEHOLDER.captures_iter(text) {
                if !names.contains(&caps[1]) {
                    return Err(invalid(format!(
                        "output uses {{{}}}, which extract doesn't define",
                        &caps[1]
                    )));
                }
            }
            Ok(())
        };
        check_text(&template.summary)?;
        for mention in &template.mentions {
            let (role, place) = match mention {
                MentionTemplate::Each(m) => {
                    if !names.contains(m.each.as_str()) {
                        return Err(invalid(format!(
                            "mentions use each: {}, which extract doesn't define",
                            m.each
                        )));
                    }
                    (&m.role, None)
                }
                MentionTemplate::One(m) => {
                    check_text(&m.district)?;
                    (&m.role, Some(&m.place))
                }
            };
            if !ROLES.contains(&role.as_str()) {
                return Err(invalid(format!(
                    "mention role {role:?} is not one of {}",
                    ROLES.join(", ")
                )));
            }
            if let Some(place) = place {
                check_text(place)?;
            }
        }
        // The fixed parts must already be a valid answer.
        let sample = Understanding {
            category: template.category.clone(),
            summary: "-".into(),
            mentions: Vec::new(),
            status: template.status.clone(),
            needs_location: template.needs_location,
        };
        sample.check().map_err(invalid)?;
        Ok(CompiledRule {
            id: rule.id.clone(),
            version: rule.version,
            scope: rule.scope.clone(),
            confidence: rule.confidence,
            cond,
            extracts,
            template,
        })
    }

    pub(crate) fn rank(&self) -> u8 {
        self.scope.rank()
    }

    /// Whether the rule's scope covers the item's source.
    pub fn covers(&self, input: &RuleInput<'_>) -> bool {
        match &self.scope {
            RuleScope::Source(s) => s == input.source_id,
            RuleScope::Platform(p) => p == input.platform,
            RuleScope::Global => true,
        }
    }

    /// The rule's answer for the item, or None when it doesn't match or extracts nothing.
    pub fn apply(&self, input: &RuleInput<'_>) -> Option<Understanding> {
        if !cond_matches(&self.cond, input) {
            return None;
        }
        let lowered: String = input.expanded_text.nfc().collect::<String>().to_lowercase();
        let mut values: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for extract in &self.extracts {
            let caps = extract.regex.captures(&lowered)?;
            let raw = caps.name("v")?.as_str().trim();
            let parts: Vec<String> = match &extract.split {
                Some(split) => split
                    .split(raw)
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect(),
                None => vec![raw.to_string()],
            };
            let parts: Vec<String> = match extract.case {
                Some(Case::Title) => parts.iter().map(|p| title_case(p)).collect(),
                None => parts,
            };
            if parts.is_empty() {
                return None;
            }
            values.insert(&extract.name, parts);
        }
        let fill = |text: &str| -> String {
            PLACEHOLDER
                .replace_all(text, |caps: &regex::Captures<'_>| {
                    values.get(&caps[1]).map(|v| v.join(", ")).unwrap_or_default()
                })
                .into_owned()
        };
        let mut mentions = Vec::new();
        for mention in &self.template.mentions {
            match mention {
                MentionTemplate::Each(m) => {
                    for place in values.get(m.each.as_str()).into_iter().flatten() {
                        mentions.push(Mention {
                            place: place.clone(),
                            role: m.role.clone(),
                            district: String::new(),
                        });
                    }
                }
                MentionTemplate::One(m) => {
                    let place = fill(&m.place);
                    if !place.trim().is_empty() {
                        mentions.push(Mention {
                            place,
                            role: m.role.clone(),
                            district: fill(&m.district),
                        });
                    }
                }
            }
        }
        let answer = Understanding {
            category: self.template.category.clone(),
            summary: fill(&self.template.summary),
            mentions,
            status: self.template.status.clone(),
            needs_location: self.template.needs_location,
        };
        match answer.check() {
            Ok(()) => Some(answer),
            Err(err) => {
                // The rule matched but filled in a blank or invalid answer: it doesn't apply,
                // and the operator should hear about it.
                tracing::warn!(rule = %self.id, %err, "rule output is not a valid answer; rule skipped");
                None
            }
        }
    }
}

fn compile_cond(id: &str, cond: &Cond) -> Result<CompiledCond, RuleError> {
    Ok(match cond {
        Cond::All(parts) => CompiledCond::All(
            parts
                .iter()
                .map(|c| compile_cond(id, c))
                .collect::<Result<_, _>>()?,
        ),
        Cond::Any(parts) => CompiledCond::Any(
            parts
                .iter()
                .map(|c| compile_cond(id, c))
                .collect::<Result<_, _>>()?,
        ),
        Cond::Not(inner) => CompiledCond::Not(Box::new(compile_cond(id, inner)?)),
        Cond::Regex(pattern) => CompiledCond::Regex(compile_pattern(id, pattern)?),
        Cond::Contains(terms) => CompiledCond::Contains(terms.clone()),
        Cond::Source(ids) => CompiledCond::Source(ids.clone()),
        Cond::Platform(names) => CompiledCond::Platform(names.clone()),
        Cond::Words { min, max } => CompiledCond::Words { min: *min, max: *max },
        Cond::HasAdminNames(wanted) => CompiledCond::HasAdminNames(*wanted),
    })
}

fn cond_matches(cond: &CompiledCond, input: &RuleInput<'_>) -> bool {
    match cond {
        CompiledCond::All(parts) => parts.iter().all(|c| cond_matches(c, input)),
        CompiledCond::Any(parts) => parts.iter().any(|c| cond_matches(c, input)),
        CompiledCond::Not(inner) => !cond_matches(inner, input),
        CompiledCond::Regex(regex) => regex.is_match(input.folded_text),
        CompiledCond::Contains(terms) => terms.iter().all(|t| input.folded_text.contains(t.as_str())),
        CompiledCond::Source(ids) => ids.iter().any(|s| s == input.source_id),
        CompiledCond::Platform(names) => names.iter().any(|p| p == input.platform),
        CompiledCond::Words { min, max } => {
            let words = WORD.find_iter(input.folded_text).count();
            min.is_none_or(|m| words >= m) && max.is_none_or(|m| words <= m)
        }
        CompiledCond::HasAdminNames(wanted) => input.has_admin_names == *wanted,
    }
}

/// Each word's first letter in upper case: "đắk lắk" → "Đắk Lắk".
fn title_case(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
