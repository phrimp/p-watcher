//! The learner and the validator (pipeline spec, "Decision engine": Learner, Validator;
//! slice 2.12), for the `understand` task. `observe-pipeline rules learn` runs it.
//!
//! 1. **Groups:** each item's latest fallback answer (the LLM's or a person's), grouped by
//!    signature (its source and the skeleton of its text). A group whose largest set of
//!    answers of one shape (category, status, needs_location, mention roles) counts at
//!    least `min_examples` items, and that has no rule yet (in any state, so a rejected
//!    one isn't proposed again), is a candidate.
//! 2. **Writing:** the LLM's `write_rule` task (llm.yaml) gets those examples (folded text,
//!    expanded text, answer) and returns a rule in the rule language, scoped to the source.
//!    Without the task, nothing is proposed (a person writes rule files by hand).
//! 3. **Validating:** the rule must reproduce every one of its examples (the same
//!    category, status, needs_location, places and roles, and people), and on the golden
//!    items of its source it matches it must give the golden category, status and
//!    needs_location, and the golden people when the label lists them (categories slice
//!    K.6). A template for a group whose answer lists people must extract them.
//!    Passing puts it in `shadow`, where the understand stage tries it next to the
//!    fallback; failing retires it with the reason. Both are recorded in `rule_events`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::engine::Learning;
use crate::eval::GoldenItem;
use crate::llm::{Asked, LlmConfig, LlmState, Reply};
use crate::normalize::Normalizer;
use crate::rules::{CompiledRule, Cond, Extract, Rule, RuleInput, RuleScope};
use crate::sources::Registry;
use crate::understanding::Understanding;

const TASK: &str = "write_rule";
/// Examples shown to `write_rule` at most.
const SHOWN: usize = 8;
/// A learned rule's confidence never claims more than this.
const MAX_CONFIDENCE: f64 = 0.95;

#[derive(Debug, thiserror::Error)]
pub enum LearnError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Store(#[from] crate::rule_store::StoreError),
    #[error("cannot set up the HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

/// What became of a candidate group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Proposed, validated, in shadow.
    Shadow(String),
    /// Proposed and failed validation: retired, with why.
    Rejected(String, String),
    /// Not proposed: why (no write_rule task, the budget, the LLM's answer).
    Skipped(String),
}

/// One item's answer as an example of its group.
#[derive(Debug, Clone)]
pub struct Example {
    pub id: i64,
    pub raw_item_id: i64,
    pub output: Understanding,
    pub source_id: String,
    /// The source's platform (from the registry; empty when unknown).
    pub platform: String,
    pub folded: String,
    pub expanded: String,
    /// The text as the understand stage masks it for the LLM (the normalizer's display
    /// text): its tokens are the ones the example's answer names.
    pub display: String,
    pub has_admin_names: bool,
}

impl Example {
    /// Its contact tokens, numbered from the same text the understand stage numbers (its
    /// display text): what a rule's `people` gives it, so a rule reproduces the answer's
    /// tokens.
    pub fn tokens(&self) -> crate::normalize::TokenMap {
        let mut masker = crate::normalize::Masker::default();
        masker.mask(&self.display);
        masker.into_tokens()
    }
}

/// The rule `write_rule` returns, before the learner gives it an id and scope.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    #[serde(rename = "match")]
    matcher: Cond,
    #[serde(default)]
    extract: BTreeMap<String, Extract>,
    output: serde_json::Value,
}

/// write_rule's answer schema: the rule as a JSON string (the rule language is recursive,
/// which strict structured output can't express), and a confidence.
pub fn rule_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {"rule": {"type": "string"}, "confidence": {"type": "number"}},
        "required": ["rule", "confidence"],
        "additionalProperties": false
    })
}

/// The id of the rule learned for a signature.
pub fn rule_id(source_id: &str, signature: &str) -> String {
    let hash: String = Sha256::digest(signature.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("learned.{source_id}.{hash}")
}

/// Reads a write_rule answer into a rule for the source (compiled, so a bad pattern is an
/// invalid answer the LLM is told about).
pub fn parse_rule(response: &serde_json::Value, id: &str, source_id: &str) -> Reply<Rule> {
    let (text, fields, confidence) = match crate::llm::read_answer(response) {
        Ok(read) => read,
        Err(reply) => return reply,
    };
    let Some(rule_text) = fields["rule"].as_str() else {
        return Reply::Invalid(text, "rule must be a JSON string".into());
    };
    let draft: Draft = match serde_json::from_str(rule_text) {
        Ok(draft) => draft,
        Err(err) => return Reply::Invalid(text, format!("rule is not a rule of the language: {err}")),
    };
    let rule = Rule {
        id: id.to_string(),
        task: "understand".into(),
        kind: "template".into(),
        scope: RuleScope::Source(source_id.to_string()),
        confidence: confidence.min(MAX_CONFIDENCE),
        matcher: draft.matcher,
        extract: draft.extract,
        output: draft.output,
        version: 1,
    };
    if let Err(err) = CompiledRule::compile(&rule) {
        return Reply::Invalid(text, format!("rule doesn't compile: {err}"));
    }
    Reply::Answer(rule, confidence)
}

/// The data block of a write_rule question: the examples.
pub fn examples_block(examples: &[Example]) -> String {
    let mut block = String::new();
    for e in examples.iter().take(SHOWN) {
        // An Understanding is strings, booleans and lists of them: it always serializes.
        let output = serde_json::to_string(&e.output).unwrap_or_default();
        // Masked before folding (the folded text is the expanded one folded): plates are
        // found in their capitals, and both lines share the tokens. Numbered from the
        // display text first, as the stage numbers the item, so the tokens shown are the
        // answer's.
        let mut masker = crate::normalize::Masker::default();
        masker.mask(&e.display);
        let expanded = masker.mask(&e.expanded);
        block.push_str(&format!(
            "<example>\nsource: {}\nfolded: {}\nexpanded: {}\nanswer: {}\n</example>\n",
            crate::llm::escape_tags(&e.source_id),
            crate::llm::escape_tags(&crate::normalize::fold(&expanded)),
            crate::llm::escape_tags(&expanded),
            crate::llm::escape_tags(&output),
        ));
    }
    block
}

/// Why a rule fails validation, or None when it passes: its own examples, then the golden
/// items of its source it matches.
pub fn validate(
    rule: &Rule,
    examples: &[Example],
    golden: &[(RuleInputOwned, Understanding)],
) -> Result<Option<String>, crate::rules::RuleError> {
    let compiled = CompiledRule::compile(rule)?;
    let mut missed = Vec::new();
    for e in examples {
        let tokens = e.tokens();
        let input = RuleInput {
            source_id: &e.source_id,
            platform: &e.platform,
            folded_text: &e.folded,
            expanded_text: &e.expanded,
            has_admin_names: e.has_admin_names,
            tokens: &tokens,
        };
        let ok = compiled.covers(&input) && compiled.apply(&input).is_some_and(|out| out.agrees(&e.output));
        if !ok {
            missed.push(e.raw_item_id);
        }
    }
    if !missed.is_empty() {
        return Ok(Some(format!(
            "does not reproduce {} of its {} examples (items {missed:?})",
            missed.len(),
            examples.len()
        )));
    }
    let mut wrong = Vec::new();
    for (input, label) in golden {
        let input = input.as_input();
        if !compiled.covers(&input) {
            continue;
        }
        let Some(out) = compiled.apply(&input) else {
            continue;
        };
        if out.category != label.category
            || out.status != label.status
            || out.needs_location != label.needs_location
        {
            wrong.push(format!("{} as {}/{}", label.summary, out.category, out.status));
        } else if label.people.is_some() && !out.same_people(label) {
            // A label of a group with people (categories slice K.6): a template that drops
            // a contact or a person isn't promoted.
            wrong.push(format!("{} with other people", label.summary));
        }
    }
    if !wrong.is_empty() {
        return Ok(Some(format!(
            "disagrees with the golden set on {}: {}",
            wrong.len(),
            wrong.join("; ")
        )));
    }
    Ok(None)
}

/// A golden item's text as a rule reads it.
#[derive(Debug, Clone)]
pub struct RuleInputOwned {
    pub source_id: String,
    pub platform: String,
    pub folded: String,
    pub expanded: String,
    pub has_admin_names: bool,
    /// Its contact tokens, as the understand stage masks it (its text; golden items are
    /// asked without contexts).
    pub tokens: crate::normalize::TokenMap,
}

impl RuleInputOwned {
    fn as_input(&self) -> RuleInput<'_> {
        RuleInput {
            source_id: &self.source_id,
            platform: &self.platform,
            folded_text: &self.folded,
            expanded_text: &self.expanded,
            has_admin_names: self.has_admin_names,
            tokens: &self.tokens,
        }
    }
}

/// The golden items as the validator reads them (normalized), with their labels.
pub fn golden_inputs(
    golden: &[GoldenItem],
    normalizer: &Normalizer,
    registry: &Registry,
) -> Vec<(RuleInputOwned, Understanding)> {
    golden
        .iter()
        .map(|g| {
            let normalized = normalizer.normalize(&crate::normalize::Input {
                title: g.row.title.as_deref(),
                text: g.row.text.as_deref(),
                published_at: g.row.published_at,
                fetched_at: g.row.fetched_at,
            });
            let mut masker = crate::normalize::Masker::default();
            masker.mask(&normalized.display_text);
            (
                RuleInputOwned {
                    source_id: g.row.source_id.clone(),
                    platform: registry.platform(&g.row.source_id).to_string(),
                    folded: normalized.folded_text,
                    expanded: normalized.expanded_text,
                    has_admin_names: !normalized.admin_names.is_empty(),
                    tokens: masker.into_tokens(),
                },
                g.label.clone(),
            )
        })
        .collect()
}

/// The candidate groups: signature → its largest set of same-shape examples, when it has
/// at least `min_examples` items and no rule yet.
pub async fn candidates(
    pool: &PgPool,
    learning: &Learning,
) -> Result<BTreeMap<String, Vec<Example>>, LearnError> {
    type Row = (
        i64,
        i64,
        String,
        serde_json::Value,
        String,
        String,
        String,
        serde_json::Value,
        String,
    );
    // Each item's latest answer, unless it was given with context attached: its place may
    // come from a comment or an article, which a rule (reading the item's text) can't see.
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, raw_item_id, signature, output, source_id, folded_text, expanded_text, admin_names, display_text
           FROM (SELECT DISTINCT ON (e.raw_item_id) e.id, e.raw_item_id, e.signature, e.output, e.created_at,
                        r.source_id, n.folded_text, n.expanded_text, n.admin_names, n.display_text
                   FROM pipeline.examples e
                   JOIN pipeline.normalized_items n ON n.raw_item_id = e.raw_item_id
                   JOIN ingest.raw_items r ON r.id = e.raw_item_id
                  WHERE e.task = 'understand' AND (e.decided_by LIKE 'llm:%' OR e.decided_by LIKE 'human:%')
                  ORDER BY e.raw_item_id, e.created_at DESC, e.id DESC) latest
          WHERE NOT EXISTS (SELECT 1 FROM pipeline.item_contexts c
                             WHERE c.raw_item_id = latest.raw_item_id AND c.attached_at <= latest.created_at)
          ORDER BY raw_item_id",
    )
    .fetch_all(pool)
    .await?;
    let mut groups: BTreeMap<String, Vec<Example>> = BTreeMap::new();
    for (id, raw_item_id, signature, output, source_id, folded, expanded, admin, display) in rows {
        let output = match Understanding::from_answer(&output) {
            Ok(output) => output,
            Err(err) => {
                tracing::warn!(example = id, %err, "an understand example doesn't read back; left out of learning");
                continue;
            }
        };
        // An answer that proposes a category (K.6) is waiting on the operator: a rule
        // learned from it would file such items under `other` for good, with no proposal,
        // and the proposal would never reach the list.
        if output.proposed_category.is_some() {
            continue;
        }
        groups.entry(signature).or_default().push(Example {
            id,
            raw_item_id,
            output,
            source_id,
            platform: String::new(),
            folded,
            expanded,
            display,
            has_admin_names: admin.as_array().is_some_and(|a| !a.is_empty()),
        });
    }
    let existing: Vec<String> = sqlx::query_scalar(
        "SELECT provenance->>'signature' FROM pipeline.rules WHERE task = 'understand' AND provenance ? 'signature'",
    )
    .fetch_all(pool)
    .await?;
    let mut out = BTreeMap::new();
    for (signature, examples) in groups {
        if existing.contains(&signature) {
            continue;
        }
        // The largest set of one shape.
        let mut best: Vec<Example> = Vec::new();
        for e in &examples {
            let same: Vec<Example> = examples
                .iter()
                .filter(|o| o.output.same_shape(&e.output))
                .cloned()
                .collect();
            if same.len() > best.len() {
                best = same;
            }
        }
        if best.len() >= learning.min_examples {
            out.insert(signature, best);
        }
    }
    Ok(out)
}

/// One learning run (see the module docs).
pub async fn learn(
    pool: &PgPool,
    learning: &Learning,
    llm: &LlmConfig,
    registry: &Registry,
    golden: &[(RuleInputOwned, Understanding)],
    now: DateTime<Utc>,
) -> Result<Vec<(String, Outcome)>, LearnError> {
    let mut groups = candidates(pool, learning).await?;
    let mut report = Vec::new();
    // Groups an existing rule (active or in shadow, learned or hand-written) already
    // answers on every example aren't proposed again.
    let mut existing = Vec::new();
    {
        let mut conn = pool.acquire().await?;
        for state in ["active", "shadow"] {
            let (rules, unreadable) = crate::rule_store::in_state(&mut conn, "understand", state).await?;
            for err in unreadable {
                tracing::error!(%err, "rule left out of the learner's duplicate check");
            }
            for rule in rules {
                match CompiledRule::compile(&rule) {
                    Ok(compiled) => existing.push(compiled),
                    Err(err) => tracing::error!(%err, "rule left out of the learner's duplicate check"),
                }
            }
        }
    }
    for examples in groups.values_mut() {
        for e in examples.iter_mut() {
            e.platform = registry.platform(&e.source_id).to_string();
        }
    }
    groups.retain(|signature, examples| {
        let handled = existing.iter().find(|rule| {
            examples.iter().all(|e| {
                let tokens = e.tokens();
                let input = RuleInput {
                    source_id: &e.source_id,
                    platform: &e.platform,
                    folded_text: &e.folded,
                    expanded_text: &e.expanded,
                    has_admin_names: e.has_admin_names,
                    tokens: &tokens,
                };
                rule.covers(&input) && rule.apply(&input).is_some()
            })
        });
        if let Some(rule) = handled {
            report.push((
                signature.clone(),
                Outcome::Skipped(format!("already answered by rule {}", rule.id)),
            ));
        }
        handled.is_none()
    });
    if groups.is_empty() {
        return Ok(report);
    }
    let state = llm.get(now);
    let settings = match state.as_deref() {
        Some(LlmState::On(settings)) => settings,
        Some(LlmState::Off(why)) => {
            report.extend(
                groups
                    .into_keys()
                    .map(|s| (s, Outcome::Skipped(format!("LLM off: {why}")))),
            );
            return Ok(report);
        }
        None => {
            report.extend(
                groups
                    .into_keys()
                    .map(|s| (s, Outcome::Skipped("no llm.yaml".into()))),
            );
            return Ok(report);
        }
    };
    let Some((task, prompt, version)) = settings.optional_task(TASK) else {
        report.extend(groups.into_keys().map(|s| {
            (
                s,
                Outcome::Skipped("llm.yaml has no write_rule task: write the rule by hand".into()),
            )
        }));
        return Ok(report);
    };
    let client = crate::llm::ClaudeClient::new()?;
    for (signature, examples) in groups {
        if crate::llm::spent_today(pool, now).await? >= settings.daily_spend_cap_usd {
            report.push((
                signature,
                Outcome::Skipped("the day's LLM budget is spent".into()),
            ));
            continue;
        }
        let source_id = examples[0].source_id.clone();
        let id = rule_id(&source_id, &signature);
        let user = examples_block(&examples);
        let question = crate::llm::Question {
            record_task: TASK,
            raw_item_id: None,
            task,
            prompt,
            prompt_version: &version,
            schema: rule_schema(),
            user: &user,
            now,
        };
        let asked = crate::llm::ask(pool, &client, settings, &question, |body| {
            parse_rule(body, &id, &source_id)
        })
        .await?;
        let (rule, by) = match asked {
            Asked::Sure { answer, by, .. } => (answer, by),
            Asked::Unsure { confidence, .. } => {
                report.push((
                    signature,
                    Outcome::Skipped(format!("the LLM was unsure ({confidence:.2})")),
                ));
                continue;
            }
            Asked::Refused => {
                report.push((signature, Outcome::Skipped("the LLM refused".into())));
                continue;
            }
            Asked::Invalid(why) => {
                report.push((signature, Outcome::Skipped(format!("no valid rule: {why}"))));
                continue;
            }
            Asked::Failed(err) => {
                report.push((signature, Outcome::Skipped(format!("the call failed: {err}"))));
                continue;
            }
        };
        let failure = validate(&rule, &examples, golden).map_err(crate::rule_store::StoreError::from)?;
        let provenance = serde_json::json!({
            "author": by, "signature": signature,
            "examples": examples.iter().map(|e| e.id).collect::<Vec<_>>(),
            // the items it was learned from: left out of its trial and audits
            "items": examples.iter().map(|e| e.raw_item_id).collect::<Vec<_>>(),
        });
        let mut tx = pool.begin().await?;
        crate::rule_store::event(&mut tx, &id, "proposed", provenance.clone(), now).await?;
        let outcome = match failure {
            None => {
                crate::rule_store::add_learned(&mut tx, &rule, "shadow", provenance, now).await?;
                crate::rule_store::event(
                    &mut tx,
                    &id,
                    "validated",
                    serde_json::json!({"examples": examples.len()}),
                    now,
                )
                .await?;
                Outcome::Shadow(id)
            }
            Some(why) => {
                crate::rule_store::add_learned(&mut tx, &rule, "retired", provenance, now).await?;
                crate::rule_store::event(
                    &mut tx,
                    &id,
                    "rejected",
                    serde_json::json!({"by": "validator", "reason": why}),
                    now,
                )
                .await?;
                Outcome::Rejected(id, why)
            }
        };
        tx.commit().await?;
        report.push((signature, outcome));
    }
    Ok(report)
}
