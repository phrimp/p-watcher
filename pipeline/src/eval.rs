//! The golden-set comparison (`observe-pipeline llm eval`; pipeline spec, "Golden-set
//! comparison"): the golden items through the live Claude API for the understand task, with
//! llm.yaml's settings or a model, effort or prompt version given on the command line,
//! scored against the labels next to cost and latency.
//!
//! - The items: each corpus root's `inbox/golden-items.jsonl` (the rows ingestion would
//!   store, written by `observe.corpus.golden_inbox`), labelled by its `golden/*.yaml`
//!   files, read at run time so a label a person corrected counts at once.
//! - Each item goes the live adapter's way: normalized, masked, the same request, the same
//!   checks and one retry of an invalid answer. Calls are recorded in `pipeline.llm_calls`
//!   as task `understand-eval` (no item): they spend the same credit, so they count toward
//!   the day's cap like any other.
//! - It spends credit, so [`run`] first gives an estimate and calls nothing until confirmed.
//! - The report names private items (the local corpus) by number only: it may be committed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Deserialize;
use sqlx::PgPool;

use crate::llm::{CallError, ClaudeClient, ItemForLlm, LlmSettings, Reply, Response, Usage};
use crate::normalize::{Input, Normalizer, fold};
use crate::understanding::Understanding;

/// The task name eval calls are recorded under.
pub const EVAL_TASK: &str = "understand-eval";
/// The golden items' inbox rows in a corpus root.
pub const ROWS_FILE: &str = "inbox/golden-items.jsonl";

#[derive(Debug, thiserror::Error)]
pub enum EvalError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
    #[error(transparent)]
    Settings(#[from] crate::llm::LlmConfigError),
    #[error(transparent)]
    Normalizer(#[from] crate::normalize::ConfigError),
    #[error("{0}")]
    Config(String),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("the API refused the key; nothing more is called: {0}")]
    Unavailable(String),
    #[error("no golden item to evaluate")]
    Empty,
    #[error(
        "--only-checked: no golden item is checked by a person yet; after checking an item \
         against docs/understand-guide.md, set its human_checked: true in corpus/golden/*.yaml"
    )]
    NoneChecked,
    #[error(
        "today's LLM spending is US${spent:.4} of the US${cap:.4} cap; this run would add about \
         US${estimate:.4}: raise daily_spend_cap_usd in llm.yaml, or run fewer items (--sample)"
    )]
    OverBudget { spent: f64, cap: f64, estimate: f64 },
}

/// A golden item: the inbox row ingestion would store, and its label.
#[derive(Debug, Clone)]
pub struct GoldenItem {
    pub fixture: String,
    pub reference: serde_json::Value,
    /// The golden file's title (for readers of the report).
    pub title: String,
    pub human_checked: bool,
    pub in_hcmc: bool,
    pub label: Understanding,
    /// From the local (private) corpus: named by number only in the report.
    pub private: bool,
    pub row: InboxRow,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InboxRow {
    pub source_id: String,
    pub title: Option<String>,
    pub text: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub fetched_at: DateTime<Utc>,
    pub golden_fixture: String,
    pub golden_item: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct GoldenFile {
    fixture: String,
    items: Vec<GoldenEntry>,
}

#[derive(Debug, Deserialize)]
struct GoldenEntry {
    item: serde_json::Value,
    #[serde(default)]
    title: String,
    human_checked: bool,
    in_hcmc: bool,
    // Read as written: the golden set is the reference, not an answer to check.
    label: Understanding,
}

/// The golden items of a corpus root (none if it has no golden rows file), in file order.
pub fn load_golden(root: &Path, private: bool) -> Result<Vec<GoldenItem>, EvalError> {
    let rows_path = root.join(ROWS_FILE);
    if !rows_path.exists() {
        return Ok(Vec::new());
    }
    let read = |path: &Path| {
        std::fs::read_to_string(path).map_err(|source| EvalError::Read {
            path: path.to_path_buf(),
            source,
        })
    };
    let mut rows: BTreeMap<(String, String), InboxRow> = BTreeMap::new();
    for (n, line) in read(&rows_path)?.lines().enumerate() {
        let row: InboxRow = serde_json::from_str(line).map_err(|e| EvalError::Invalid {
            path: rows_path.clone(),
            problem: format!("line {}: {e}", n + 1),
        })?;
        rows.insert((row.golden_fixture.clone(), row.golden_item.to_string()), row);
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join("golden"))
        .map_err(|source| EvalError::Read {
            path: root.join("golden"),
            source,
        })?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()
        .map_err(|source| EvalError::Read {
            path: root.join("golden"),
            source,
        })?;
    files.retain(|p| p.extension().is_some_and(|e| e == "yaml"));
    files.sort();
    let mut items = Vec::new();
    for path in files {
        let file: GoldenFile = serde_saphyr::from_str(&read(&path)?).map_err(|e| EvalError::Invalid {
            path: path.clone(),
            problem: e.to_string(),
        })?;
        for entry in file.items {
            entry.label.check().map_err(|problem| EvalError::Invalid {
                path: path.clone(),
                problem: format!("label of {}: {problem}", entry.item),
            })?;
            let row = rows
                .get(&(file.fixture.clone(), entry.item.to_string()))
                .cloned()
                .ok_or_else(|| EvalError::Invalid {
                    path: path.clone(),
                    problem: format!(
                        "item {} has no row in {ROWS_FILE}: run `python -m observe.corpus.golden_inbox`",
                        entry.item
                    ),
                })?;
            items.push(GoldenItem {
                fixture: file.fixture.clone(),
                reference: entry.item,
                title: entry.title,
                human_checked: entry.human_checked,
                in_hcmc: entry.in_hcmc,
                label: entry.label,
                private,
                row,
            });
        }
    }
    Ok(items)
}

/// What to run.
#[derive(Debug, Clone, Default)]
pub struct EvalOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: Option<String>,
    /// Only this many items, spread evenly over the set.
    pub sample: Option<usize>,
    /// Only items a person checked.
    pub only_checked: bool,
    /// Calls in flight at once (at least 1).
    pub concurrency: usize,
}

/// The items an evaluation with these options covers.
pub fn select(items: Vec<GoldenItem>, options: &EvalOptions) -> Vec<GoldenItem> {
    let items: Vec<GoldenItem> = items
        .into_iter()
        .filter(|i| !options.only_checked || i.human_checked)
        .collect();
    match options.sample {
        Some(n) if n < items.len() => {
            let step = items.len() as f64 / n as f64;
            let picked: BTreeSet<usize> = (0..n).map(|k| (k as f64 * step) as usize).collect();
            items
                .into_iter()
                .enumerate()
                .filter(|(i, _)| picked.contains(i))
                .map(|(_, item)| item)
                .collect()
        }
        _ => items,
    }
}

/// What a run would cost, before anything is called.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    pub items: usize,
    pub cost_usd: f64,
    /// Where the figure comes from.
    pub basis: String,
}

impl std::fmt::Display for Estimate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} items, about US${:.4} ({})",
            self.items, self.cost_usd, self.basis
        )
    }
}

/// The estimate: the average cost of this model and prompt's earlier calls when there are
/// some, else a rough count from the text (about 3 characters a token, 300 output tokens
/// and the prompt written to the cache once).
pub async fn estimate(
    pool: &PgPool,
    settings: &LlmSettings,
    items: &[GoldenItem],
) -> Result<Estimate, EvalError> {
    let (calls, average): (i64, Option<f64>) = sqlx::query_as(
        "SELECT count(*), avg(cost_usd) FROM (
             SELECT cost_usd FROM pipeline.llm_calls
              WHERE model = $1 AND prompt_version = $2 AND outcome <> 'error'
              ORDER BY id DESC LIMIT 500) recent",
    )
    .bind(&settings.understand.model)
    .bind(settings.understand_version())
    .fetch_one(pool)
    .await?;
    if let Some(average) = average.filter(|_| calls >= 5) {
        return Ok(Estimate {
            items: items.len(),
            cost_usd: average * items.len() as f64,
            basis: format!(
                "the average of the last {calls} calls of {} with {}",
                settings.understand.model,
                settings.understand_version()
            ),
        });
    }
    let prompt_tokens = settings.understand_prompt.chars().count() as i64 / 3;
    let mut usage = Usage {
        cache_write: prompt_tokens,
        ..Usage::default()
    };
    // The first call writes the prompt to the cache; the others read it.
    usage.cache_read -= prompt_tokens;
    for item in items {
        let chars = item.row.title.as_deref().unwrap_or("").chars().count()
            + item.row.text.as_deref().unwrap_or("").chars().count();
        usage.input += chars as i64 / 3 + 100;
        usage.cache_read += prompt_tokens;
        usage.output += 300;
    }
    usage.cache_read = usage.cache_read.max(0);
    Ok(Estimate {
        items: items.len(),
        cost_usd: settings.cost(&settings.understand.model, &usage),
        basis: "counted from the text: no earlier calls of this model and prompt".into(),
    })
}

/// How one item went.
#[derive(Debug, Clone)]
pub struct ItemResult {
    pub index: usize,
    /// ok | unsure | invalid | refused | error, or budget (not called: the day's cap)
    pub outcome: String,
    pub answer: Option<Understanding>,
    pub confidence: Option<f64>,
    pub cost_usd: f64,
    pub latency_ms: i64,
    pub error: Option<String>,
    /// The item's phone and email tokens as it was masked (`[số điện thoại 1]`): the
    /// contacts an answer of a non-news item should assign to someone.
    pub contact_tokens: Vec<String>,
}

/// The settings files an evaluation reads besides llm.yaml: the item is normalized,
/// assessed by the gate (for its ad signals) and asked about as the pipeline would.
pub struct EvalConfig {
    pub normalizer: Normalizer,
    pub categories: crate::categories::Categories,
    pub gate: crate::quality::Gate,
}

/// What every item's evaluation shares.
struct Run<'a> {
    pool: &'a PgPool,
    client: &'a ClaudeClient,
    settings: &'a LlmSettings,
    config: &'a EvalConfig,
    now: DateTime<Utc>,
    /// `understand/<version>`, as recorded on each call.
    prompt_version: String,
    /// What today's calls have cost so far, this run's included: no call once it reaches
    /// the daily cap, so an eval can't leave the live pipeline without budget.
    spent: std::sync::Mutex<f64>,
}

impl Run<'_> {
    fn spent(&self) -> std::sync::MutexGuard<'_, f64> {
        // A running sum every write leaves whole: a panic elsewhere can't half-update it.
        self.spent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records a call. A failed write is logged, not fatal: the credit is already spent,
    /// and the rest of the run (and its report) is still worth having.
    async fn record(&self, response: Option<&Response>, latency_ms: i64, outcome: &str, error: Option<&str>) {
        let call = crate::llm::CallRecord {
            task: EVAL_TASK,
            raw_item_id: None,
            settings: self.settings,
            model: &self.settings.understand.model,
            prompt_version: &self.prompt_version,
            response,
            latency_ms,
            outcome,
            error,
            called_at: self.now,
            batch: None,
        };
        if let Err(err) = crate::llm::record_call(self.pool, &call).await {
            tracing::error!(%err, outcome, request_id = ?response.and_then(|r| r.request_id.as_deref()),
                "cannot record an eval call in llm_calls; today's spending there is short by its cost");
        }
    }
}

/// Runs every item through the API (`options.concurrency` at a time) and scores them.
/// Stops at once if the API refuses the key. Items reached after the day's spend cap get
/// the outcome `budget` without a call.
pub async fn run(
    pool: &PgPool,
    client: &ClaudeClient,
    settings: &LlmSettings,
    config: &EvalConfig,
    items: &[GoldenItem],
    options: &EvalOptions,
    now: DateTime<Utc>,
) -> Result<Report, EvalError> {
    if items.is_empty() {
        return Err(EvalError::Empty);
    }
    let started = std::time::Instant::now();
    let shared = Run {
        pool,
        client,
        settings,
        config,
        now,
        prompt_version: settings.understand_version(),
        spent: std::sync::Mutex::new(crate::llm::spent_today(pool, now).await?),
    };
    let shared = &shared;
    let mut stream = futures::stream::iter(
        items
            .iter()
            .enumerate()
            .map(|(index, item)| async move { evaluate(shared, index, item).await }),
    )
    .buffer_unordered(options.concurrency.max(1));
    let mut results = Vec::with_capacity(items.len());
    while let Some(result) = stream.next().await {
        // An error (a refused key) ends the run here: dropping the stream cancels the
        // calls in flight, and no other item is started.
        results.push(result?);
    }
    results.sort_by_key(|r| r.index);
    Ok(Report::new(
        settings,
        items,
        &results,
        started.elapsed().as_secs(),
        now,
    ))
}

async fn evaluate(run: &Run<'_>, index: usize, item: &GoldenItem) -> Result<ItemResult, EvalError> {
    let settings = run.settings;
    let normalized = run.config.normalizer.normalize(&Input {
        title: item.row.title.as_deref(),
        text: item.row.text.as_deref(),
        published_at: item.row.published_at,
        fetched_at: item.row.fetched_at,
    });
    // The item as the understand stage sends it: the display text, masked in item_block,
    // with the gate's ad signals as a hint (for a prompt that lists the categories), and
    // the same texts for the place check.
    let flags = normalized.flag_names();
    let verdict = run.config.gate.assess(&crate::quality::GateInput {
        folded_text: &normalized.folded_text,
        flags: &flags,
        names_city_units: !normalized.admin_names.is_empty(),
        scope: crate::quality::Scope::City,
    });
    let no_signals: Vec<String> = Vec::new();
    let masked = crate::llm::understand_block(
        &ItemForLlm {
            source_id: &item.row.source_id,
            published_at: item.row.published_at,
            text: &normalized.display_text,
            ad_signals: if settings.lists_categories() {
                &verdict.ad_signals
            } else {
                &no_signals
            },
        },
        &[],
    );
    let block = masked.text;
    let display_folded = fold(&normalized.display_text);
    let texts = [display_folded.as_str(), normalized.folded_text.as_str()];
    let mut result = ItemResult {
        index,
        outcome: "error".into(),
        answer: None,
        confidence: None,
        cost_usd: 0.0,
        latency_ms: 0,
        error: None,
        contact_tokens: masked
            .tokens
            .iter()
            .map(|(token, _)| token.to_string())
            .filter(|t| !t.starts_with(&format!("[{}", crate::normalize::PLATE_TOKEN)))
            .collect(),
    };
    let mut retry: Option<(String, String)> = None;
    loop {
        if *run.spent() >= settings.daily_spend_cap_usd {
            result.outcome = "budget".into();
            return Ok(result);
        }
        let body = crate::llm::understand_request(
            settings,
            &run.config.categories,
            &block,
            retry.as_ref().map(|(t, p)| (t.as_str(), p.as_str())),
        );
        let started = std::time::Instant::now();
        let call = run.client.messages(settings, &body).await;
        let latency = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        result.latency_ms += latency;
        let response = match call {
            Ok(response) => response,
            Err(err) => {
                run.record(None, latency, "error", Some(&err.to_string())).await;
                if let CallError::Unavailable(why) = err {
                    return Err(EvalError::Unavailable(why));
                }
                result.outcome = "error".into();
                result.error = Some(err.to_string());
                return Ok(result);
            }
        };
        let cost = settings.cost_of(&response);
        result.cost_usd += cost;
        *run.spent() += cost;
        match crate::stages::checked(
            crate::llm::parse_understanding(&response.body, &texts),
            &response.body,
            &run.config.categories,
            &masked.tokens,
        ) {
            Reply::Answer(answer, confidence) => {
                let sure = confidence >= settings.understand.confidence_threshold;
                let outcome = if sure { "ok" } else { "unsure" };
                run.record(Some(&response), latency, outcome, None).await;
                result.outcome = outcome.into();
                result.answer = Some(answer);
                result.confidence = Some(confidence);
                return Ok(result);
            }
            Reply::Refused => {
                run.record(Some(&response), latency, "refused", None).await;
                result.outcome = "refused".into();
                return Ok(result);
            }
            Reply::Invalid(text, problem) => {
                run.record(Some(&response), latency, "invalid", Some(&problem))
                    .await;
                if retry.is_some() {
                    result.outcome = "invalid".into();
                    result.error = Some(problem);
                    return Ok(result);
                }
                retry = Some((text, problem));
            }
        }
    }
}

/// A share: right out of total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Share {
    pub right: usize,
    pub total: usize,
}

impl Share {
    fn add(&mut self, right: bool) {
        self.total += 1;
        if right {
            self.right += 1;
        }
    }

    pub fn percent(&self) -> Option<f64> {
        (self.total > 0).then(|| 100.0 * self.right as f64 / self.total as f64)
    }
}

impl std::fmt::Display for Share {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.percent() {
            Some(p) => write!(f, "{p:.1}% ({}/{})", self.right, self.total),
            None => write!(f, "– (0)"),
        }
    }
}

/// A row of the report's list of disagreements.
#[derive(Debug, Clone, PartialEq)]
pub struct Disagreement {
    /// The item's title, or `private item <n>`.
    pub item: String,
    pub expected: String,
    pub answered: String,
    pub confidence: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub ran_at: DateTime<Utc>,
    pub model: String,
    pub effort: String,
    pub prompt: String,
    pub settings_hash: String,
    pub threshold: f64,
    pub items: usize,
    pub private_items: usize,
    pub human_checked: usize,
    pub outcomes: BTreeMap<String, usize>,
    /// Every item: an item without a usable answer counts as wrong.
    pub category: Share,
    /// Only the items a person checked.
    pub category_checked: Share,
    /// Only the items about the city (labelled `in_hcmc`): the ones the map shows.
    pub category_in_city: Share,
    /// Only the answers at or above the threshold (those the pipeline uses unseen).
    pub category_accepted: Share,
    /// Only the items labelled news: what `understand/5` must not do worse on than
    /// `understand/4` (docs/specs/categories.md, "Testing Decisions").
    pub category_news: Share,
    /// Group and category on the items labelled whats_on, classified or flagged (the
    /// spec's gates: group at least 90%, category at least 80%).
    pub group_new: Share,
    pub category_new: Share,
    /// The group, every item.
    pub group: Share,
    /// The phone and email tokens of the items labelled whats_on, classified or flagged
    /// that the answer gives to some person (the spec's gate: at least 90%).
    pub contacts_recall: Share,
    pub status: Share,
    pub needs_location: Share,
    /// Answer places that match a labelled place.
    pub place_precision: Share,
    /// Labelled places an answer place matches.
    pub place_recall: Share,
    /// Labelled category → answered category → count (answers only).
    pub confusion: BTreeMap<String, BTreeMap<String, usize>>,
    /// Accuracy per confidence band (answers only).
    pub calibration: BTreeMap<String, Share>,
    pub cost_usd: f64,
    pub latency_p50_ms: i64,
    pub latency_p95_ms: i64,
    pub wall_seconds: u64,
    pub disagreements: Vec<Disagreement>,
    /// Each public item's label and answer (one JSON object each), for a person checking
    /// the golden set. Private items are left out: the file may be committed.
    pub answers: Vec<serde_json::Value>,
}

/// A place in an answer matches a labelled one when the words of one are all among the
/// other's (accents and case aside): "Thủ Thiêm" matches "cầu Thủ Thiêm".
pub fn same_place(a: &str, b: &str) -> bool {
    let words = |s: &str| -> BTreeSet<String> {
        fold(s)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect()
    };
    let (a, b) = (words(a), words(b));
    !a.is_empty() && !b.is_empty() && (a.is_subset(&b) || b.is_subset(&a))
}

/// The confidence bands of the report, highest first.
const BANDS: [&str; 5] = ["0.9–1.0", "0.8–0.9", "0.7–0.8", "0.5–0.7", "below 0.5"];

fn band(confidence: f64) -> String {
    let index = match confidence {
        c if c >= 0.9 => 0,
        c if c >= 0.8 => 1,
        c if c >= 0.7 => 2,
        c if c >= 0.5 => 3,
        _ => 4,
    };
    BANDS[index].to_string()
}

fn percentile(sorted: &[i64], p: f64) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
    sorted[rank.min(sorted.len() - 1)]
}

impl Report {
    pub fn new(
        settings: &LlmSettings,
        items: &[GoldenItem],
        results: &[ItemResult],
        wall_seconds: u64,
        ran_at: DateTime<Utc>,
    ) -> Report {
        let mut report = Report {
            ran_at,
            model: settings.understand.model.clone(),
            effort: settings.understand.effort.clone(),
            prompt: settings.understand_version(),
            settings_hash: settings.hash.clone(),
            threshold: settings.understand.confidence_threshold,
            items: items.len(),
            private_items: items.iter().filter(|i| i.private).count(),
            human_checked: items.iter().filter(|i| i.human_checked).count(),
            outcomes: BTreeMap::new(),
            category: Share::default(),
            category_checked: Share::default(),
            category_in_city: Share::default(),
            category_accepted: Share::default(),
            category_news: Share::default(),
            group_new: Share::default(),
            category_new: Share::default(),
            group: Share::default(),
            contacts_recall: Share::default(),
            status: Share::default(),
            needs_location: Share::default(),
            place_precision: Share::default(),
            place_recall: Share::default(),
            confusion: BTreeMap::new(),
            calibration: BTreeMap::new(),
            cost_usd: results.iter().map(|r| r.cost_usd).sum(),
            latency_p50_ms: 0,
            latency_p95_ms: 0,
            wall_seconds,
            disagreements: Vec::new(),
            answers: Vec::new(),
        };
        let mut latencies: Vec<i64> = results.iter().map(|r| r.latency_ms).collect();
        latencies.sort_unstable();
        report.latency_p50_ms = percentile(&latencies, 50.0);
        report.latency_p95_ms = percentile(&latencies, 95.0);
        let mut private_number = 0;
        for (item, result) in items.iter().zip(results) {
            *report.outcomes.entry(result.outcome.clone()).or_default() += 1;
            if !item.private {
                report.answers.push(serde_json::json!({
                    "fixture": item.fixture,
                    "item": item.reference,
                    "title": item.title,
                    "in_hcmc": item.in_hcmc,
                    "human_checked": item.human_checked,
                    "label": item.label,
                    "outcome": result.outcome,
                    "answer": result.answer,
                    "confidence": result.confidence,
                    "category_agrees": result.answer.as_ref().map(|a| a.category == item.label.category),
                    "group_agrees": result.answer.as_ref().map(|a| a.group == item.label.group),
                }));
            }
            let label = &item.label;
            let name = if item.private {
                private_number += 1;
                format!("private item {private_number}")
            } else {
                item.title.clone()
            };
            let right = result
                .answer
                .as_ref()
                .is_some_and(|a| a.category == label.category);
            report.category.add(right);
            let group_right = result.answer.as_ref().is_some_and(|a| a.group == label.group);
            report.group.add(group_right);
            if label.group == crate::categories::Group::News {
                report.category_news.add(right);
            } else {
                report.group_new.add(group_right);
                report.category_new.add(right);
                let given: BTreeSet<&str> = result
                    .answer
                    .iter()
                    .flat_map(|a| a.people.iter().flatten())
                    .flat_map(|p| p.contacts.iter().map(|c| c.value.as_str()))
                    .collect();
                for token in &result.contact_tokens {
                    report
                        .contacts_recall
                        .add(given.iter().any(|value| value.contains(token.as_str())));
                }
            }
            if item.human_checked {
                report.category_checked.add(right);
            }
            if item.in_hcmc {
                report.category_in_city.add(right);
            }
            let Some(answer) = &result.answer else {
                report.disagreements.push(Disagreement {
                    item: name,
                    expected: label.category.clone(),
                    // A private item's error may quote its text (a place it names).
                    answered: match result.error.as_deref().filter(|_| !item.private) {
                        Some(e) => {
                            format!("({}: {})", result.outcome, e.chars().take(80).collect::<String>())
                        }
                        None => format!("({})", result.outcome),
                    },
                    confidence: None,
                });
                continue;
            };
            let confidence = result.confidence.unwrap_or(0.0);
            if confidence >= report.threshold {
                report.category_accepted.add(right);
            }
            report.calibration.entry(band(confidence)).or_default().add(right);
            *report
                .confusion
                .entry(label.category.clone())
                .or_default()
                .entry(answer.category.clone())
                .or_default() += 1;
            report.status.add(answer.status == label.status);
            report
                .needs_location
                .add(answer.needs_location == label.needs_location);
            for mention in &answer.mentions {
                report.place_precision.add(
                    label
                        .mentions
                        .iter()
                        .any(|m| same_place(&m.place, &mention.place)),
                );
            }
            for mention in &label.mentions {
                report.place_recall.add(
                    answer
                        .mentions
                        .iter()
                        .any(|m| same_place(&m.place, &mention.place)),
                );
            }
            if !right {
                report.disagreements.push(Disagreement {
                    item: name,
                    expected: label.category.clone(),
                    answered: answer.category.clone(),
                    confidence: result.confidence,
                });
            }
        }
        report
    }

    /// The report as Markdown, for the terminal and for docs/evals/.
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        let line = |out: &mut String, text: String| {
            out.push_str(&text);
            out.push('\n');
        };
        line(
            &mut out,
            format!(
                "# understand eval: {} · effort {} · {}",
                self.model, self.effort, self.prompt
            ),
        );
        line(&mut out, String::new());
        line(
            &mut out,
            format!(
                "Run {} · settings {} · confidence threshold {}",
                self.ran_at.format("%Y-%m-%d %H:%M UTC"),
                self.settings_hash,
                self.threshold
            ),
        );
        line(
            &mut out,
            format!(
                "{} golden items ({} private, {} checked by a person)",
                self.items, self.private_items, self.human_checked
            ),
        );
        line(&mut out, String::new());
        line(&mut out, "| Measure | Result |".into());
        line(&mut out, "|---|---|".into());
        let rows = [
            ("Category, every item", self.category.to_string()),
            (
                "Category, items about the city",
                self.category_in_city.to_string(),
            ),
            (
                "Category, items a person checked",
                self.category_checked.to_string(),
            ),
            (
                "Category, answers at or above the threshold",
                self.category_accepted.to_string(),
            ),
            ("Category, items labelled news", self.category_news.to_string()),
            ("Group, every item", self.group.to_string()),
            (
                "Group, items labelled what's-on, classified or flagged",
                self.group_new.to_string(),
            ),
            (
                "Category, items labelled what's-on, classified or flagged",
                self.category_new.to_string(),
            ),
            (
                "Contacts recall (their tokens given to someone)",
                self.contacts_recall.to_string(),
            ),
            ("Status (answers)", self.status.to_string()),
            ("needs_location (answers)", self.needs_location.to_string()),
            (
                "Place precision (answer places in the label)",
                self.place_precision.to_string(),
            ),
            (
                "Place recall (label places in the answer)",
                self.place_recall.to_string(),
            ),
            (
                "Outcomes",
                self.outcomes
                    .iter()
                    .map(|(k, v)| format!("{k} {v}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (
                "Cost",
                format!(
                    "US${:.4} (US${:.6} an item)",
                    self.cost_usd,
                    self.cost_usd / self.items.max(1) as f64
                ),
            ),
            (
                "Latency per item",
                format!(
                    "p50 {} ms, p95 {} ms ({} s in all)",
                    self.latency_p50_ms, self.latency_p95_ms, self.wall_seconds
                ),
            ),
        ];
        for (measure, result) in rows {
            line(&mut out, format!("| {measure} | {result} |"));
        }
        line(&mut out, String::new());
        line(&mut out, "## Accuracy by confidence".into());
        line(&mut out, String::new());
        line(&mut out, "| Confidence | Category right |".into());
        line(&mut out, "|---|---|".into());
        for band in BANDS {
            if let Some(share) = self.calibration.get(band) {
                line(&mut out, format!("| {band} | {share} |"));
            }
        }
        line(&mut out, String::new());
        line(&mut out, "## Categories (label → answer)".into());
        line(&mut out, String::new());
        for (label, answers) in &self.confusion {
            let answers = answers
                .iter()
                .map(|(a, n)| format!("{a} {n}"))
                .collect::<Vec<_>>()
                .join(", ");
            line(&mut out, format!("- {label} → {answers}"));
        }
        line(&mut out, String::new());
        line(
            &mut out,
            format!("## Disagreements on the category ({})", self.disagreements.len()),
        );
        line(&mut out, String::new());
        line(&mut out, "| Item | Label | Answer | Confidence |".into());
        line(&mut out, "|---|---|---|---|".into());
        for d in &self.disagreements {
            line(
                &mut out,
                format!(
                    "| {} | {} | {} | {} |",
                    d.item.replace('|', "\\|"),
                    d.expected,
                    d.answered.replace('|', "\\|"),
                    d.confidence
                        .map(|c| format!("{c:.2}"))
                        .unwrap_or_else(|| "–".into())
                ),
            );
        }
        out
    }
}

/// Where the golden items come from.
#[derive(Debug, Clone)]
pub struct Corpora {
    /// The committed corpus (public items).
    pub public: PathBuf,
    /// The local corpus (private items), when it is there.
    pub private: Option<PathBuf>,
}

/// What the command did: only estimated (not confirmed), or ran.
#[derive(Debug, Clone)]
pub enum Outcome {
    Estimated(Estimate),
    Ran(Estimate, Box<Report>),
}

/// `llm eval`: llm.yaml's settings (with the options' replacements), the selected golden
/// items, the estimate, and the run itself only when `confirmed`.
pub async fn command(
    pool: &PgPool,
    client: &ClaudeClient,
    config_dir: &Path,
    corpora: &Corpora,
    options: &EvalOptions,
    confirmed: bool,
    now: DateTime<Utc>,
) -> Result<Outcome, EvalError> {
    let llm_yaml = config_dir.join("llm.yaml");
    let bytes = std::fs::read(&llm_yaml).map_err(|source| EvalError::Read {
        path: llm_yaml.clone(),
        source,
    })?;
    // Run even with `enabled: false`: an operator may measure before switching the LLM on.
    let settings = LlmSettings::from_bytes(&llm_yaml, bytes)?.with_understand(
        options.model.as_deref(),
        options.effort.as_deref(),
        options.prompt.as_deref(),
    )?;
    let config = EvalConfig {
        normalizer: Normalizer::from_file(&config_dir.join("normalizer.yaml"))?,
        categories: crate::categories::Categories::from_file(&config_dir.join("categories.yaml"))
            .map_err(|e| EvalError::Config(e.to_string()))?,
        gate: crate::quality::Gate::from_file(&config_dir.join("quality.yaml"))
            .map_err(|e| EvalError::Config(e.to_string()))?,
    };
    let mut items = load_golden(&corpora.public, false)?;
    if let Some(private) = corpora.private.as_deref().filter(|p| p.exists()) {
        items.extend(load_golden(private, true)?);
    }
    let items = select(items, options);
    if items.is_empty() {
        return Err(if options.only_checked {
            EvalError::NoneChecked
        } else {
            EvalError::Empty
        });
    }
    let estimate = estimate(pool, &settings, &items).await?;
    let spent = crate::llm::spent_today(pool, now).await?;
    if spent + estimate.cost_usd > settings.daily_spend_cap_usd {
        return Err(EvalError::OverBudget {
            spent,
            cap: settings.daily_spend_cap_usd,
            estimate: estimate.cost_usd,
        });
    }
    if !confirmed {
        return Ok(Outcome::Estimated(estimate));
    }
    let report = run(pool, client, &settings, &config, &items, options, now).await?;
    Ok(Outcome::Ran(estimate, Box::new(report)))
}
