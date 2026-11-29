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
//! - output (understand): category (`group/name`; the stage checks it is in
//!   config/categories.yaml), status, needs_location, summary, mentions; `{name}`
//!   inserts a value (a list joins with ", "); a mention is a template `{place, role,
//!   district}` or `{each: <value>, role}`, one mention per item.
//! - output `people` (categories slice K.6): required for the groups whose answer lists
//!   people (`whats_on`, `classified`, `flagged`), refused for news. Each person is a
//!   template `{name, role, contacts}`; a contact is `{every: phone | email, kind}` (every
//!   phone or email token of the item, in the masker's order, as a contact of that kind) or
//!   `{kind, value}` (a template, for a handle or a link as written; never a phone or an
//!   email, which are tokens). A rule reads the unmasked text, but never puts a real phone
//!   or email in its answer: contacts come from the item's masking ([`RuleInput::tokens`]),
//!   and a filled name, value, summary or mention that holds one makes the rule not apply.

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
    /// The item's contact tokens, as the understand stage masks it for the LLM: what a
    /// template's `people` may name.
    pub tokens: &'a crate::normalize::TokenMap,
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
    /// An old bare id (`weather`) is read as its news category.
    #[serde(deserialize_with = "crate::categories::deserialize_id")]
    category: String,
    status: String,
    needs_location: bool,
    summary: String,
    mentions: Vec<MentionTemplate>,
    /// Required for the groups whose answer lists people, refused for news.
    #[serde(default)]
    people: Option<Vec<PersonTemplate>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonTemplate {
    /// A template; empty when the post names nobody.
    #[serde(default)]
    name: String,
    role: String,
    contacts: Vec<ContactTemplate>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ContactTemplate {
    Every(EveryContact),
    One(OneContact),
}

/// Every token of one kind in the item, each a contact of `kind`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EveryContact {
    every: TokenKind,
    kind: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TokenKind {
    Phone,
    Email,
}

impl TokenKind {
    fn name(self) -> &'static str {
        match self {
            TokenKind::Phone => "phone",
            TokenKind::Email => "email",
        }
    }

    fn label(self) -> &'static str {
        match self {
            TokenKind::Phone => crate::normalize::PHONE_TOKEN,
            TokenKind::Email => crate::normalize::EMAIL_TOKEN,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OneContact {
    kind: String,
    value: String,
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
        let group = crate::categories::group_of(&template.category).unwrap_or(crate::categories::Group::News);
        match (&template.people, group.people_required()) {
            (None, true) => {
                return Err(invalid(format!(
                    "output: a template for the group {} must extract people (output.people, possibly [])",
                    group.id()
                )));
            }
            (Some(_), false) => {
                return Err(invalid(format!(
                    "output: the group {} has no people: leave output.people out",
                    group.id()
                )));
            }
            _ => {}
        }
        for person in template.people.iter().flatten() {
            check_text(&person.name)?;
            if !crate::people::ROLES.contains(&person.role.as_str()) {
                return Err(invalid(format!(
                    "people: role {:?} is not one of {}",
                    person.role,
                    crate::people::ROLES.join(", ")
                )));
            }
            for contact in &person.contacts {
                let kind = match contact {
                    ContactTemplate::Every(c) => &c.kind,
                    ContactTemplate::One(c) => {
                        check_text(&c.value)?;
                        &c.kind
                    }
                };
                if !crate::people::KINDS.contains(&kind.as_str()) {
                    return Err(invalid(format!(
                        "people: contact kind {kind:?} is not one of {}",
                        crate::people::KINDS.join(", ")
                    )));
                }
                // Only the shapes an answer can hold: a phone token is a phone or a Zalo
                // contact, an email token an email; a phone or an email is always a token.
                match contact {
                    ContactTemplate::Every(c) => {
                        let fits = match c.every {
                            TokenKind::Phone => ["phone", "zalo"].contains(&c.kind.as_str()),
                            TokenKind::Email => c.kind == "email",
                        };
                        if !fits {
                            return Err(invalid(format!(
                                "people: every {} can't be a {:?} contact",
                                c.every.name(),
                                c.kind
                            )));
                        }
                    }
                    ContactTemplate::One(c) if ["phone", "email"].contains(&c.kind.as_str()) => {
                        return Err(invalid(format!(
                            "people: a {} contact comes from the item's tokens ({{every: {}, kind: {}}}), not a value",
                            c.kind, c.kind, c.kind
                        )));
                    }
                    ContactTemplate::One(_) => {}
                }
            }
        }
        // The fixed parts must already be a valid answer.
        let sample = Understanding {
            group,
            category: template.category.clone(),
            proposed_category: None,
            people: template.people.as_ref().map(|_| Vec::new()),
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
        let people = match &self.template.people {
            None => None,
            Some(templates) => {
                let mut people = Vec::with_capacity(templates.len());
                for t in templates {
                    let mut contacts = Vec::new();
                    for contact in &t.contacts {
                        match contact {
                            ContactTemplate::Every(c) => {
                                contacts.extend(input.tokens.of_kind(c.every.label()).into_iter().map(
                                    |token| crate::people::Contact {
                                        kind: c.kind.clone(),
                                        value: token.to_string(),
                                    },
                                ));
                            }
                            ContactTemplate::One(c) => {
                                let value = fill(&c.value);
                                if !value.trim().is_empty() {
                                    contacts.push(crate::people::Contact {
                                        kind: c.kind.clone(),
                                        value,
                                    });
                                }
                            }
                        }
                    }
                    people.push(crate::people::Person {
                        name: fill(&t.name).trim().to_string(),
                        role: t.role.clone(),
                        contacts,
                    });
                }
                // What the rule filled in from the text must not be a phone or an email: the
                // answer is stored outside the private schema.
                let unmasked = people
                    .iter()
                    .find(|p| holds_contact(&p.name) || p.contacts.iter().any(|c| holds_contact(&c.value)));
                if let Some(person) = unmasked {
                    tracing::warn!(rule = %self.id, role = person.role, "rule output would carry a real phone or email; rule skipped");
                    return None;
                }
                Some(people)
            }
        };
        let answer = Understanding {
            group: crate::categories::group_of(&self.template.category)
                .unwrap_or(crate::categories::Group::News),
            category: self.template.category.clone(),
            proposed_category: None,
            people,
            summary: fill(&self.template.summary),
            mentions,
            status: self.template.status.clone(),
            needs_location: self.template.needs_location,
        };
        // Nor in the summary or a mention: the answer is stored outside the private schema
        // (and the summary is published).
        if holds_contact(&answer.summary)
            || answer
                .mentions
                .iter()
                .any(|m| holds_contact(&m.place) || holds_contact(&m.district))
        {
            tracing::warn!(rule = %self.id, "rule summary or mention would carry a real phone or email; rule skipped");
            return None;
        }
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

/// Whether the text holds a phone number or an email the masker would mask.
fn holds_contact(text: &str) -> bool {
    let mut masker = crate::normalize::Masker::default();
    masker.mask(text);
    masker
        .tokens()
        .iter()
        .any(|(token, _)| !token.starts_with(&format!("[{}", crate::normalize::PLATE_TOKEN)))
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
