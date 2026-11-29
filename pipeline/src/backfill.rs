//! The categories backfill (categories spec, "Metrics and backfill"; implementation plan
//! slice K.5): once `understand/5` has passed its eval and the gate no longer quarantines
//! `ad`, the inbox rows first seen since a start (by default [`DAYS`] × 24 h before now) are
//! put through the new rules, in three parts
//! ([`Selection`]), each a batch replay ([`crate::batch::submit`]) under the daily cap:
//!
//! - `ad_only`: replayed from the gate, the items quarantined for `ad` and nothing else;
//! - `news_other`: replayed from understand, the items understood as `news/other`;
//! - `regroup`: replayed from the duplicate detector, the items understood into
//!   `whats_on` or `classified` but assembled by `assemble-1` (before the groups' rules,
//!   K.4): a version change replays nothing by itself, and such an item may still sit in a
//!   news-like story.
//!
//! [`Backfill::plan`] (the dry run) counts each part's items and the questions the LLM would be asked,
//! with their estimated cost, whatever the preconditions; [`Backfill::run`] refuses unless every one
//! is met ([`unmet`]), unless there is a cost basis for its questions
//! ([`crate::batch::cost_basis`]), and unless the whole backfill fits within what is left of
//! today's cap, then sends the parts. Its questions are asked with the ad signals the gate
//! in force gives now ([`crate::stages::Understand::regating`]), as the items will carry them
//! once re-gated. `batch collect` replays each part once its answers are in.

use std::fmt;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

use crate::llm::LlmSettings;
use crate::quality::Gate;

pub use crate::replay::Selection;

/// The window the backfill covers by default: inbox rows first seen in the `DAYS` × 24 h
/// before now (`--since` sets another start, so runs split over days share one window).
pub const DAYS: i64 = 14;

/// A precondition of the real run that isn't met.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unmet {
    /// llm.yaml missing, invalid or switched off.
    LlmOff(String),
    /// The understand prompt in llm.yaml isn't `understand/5` (or a later one listing the
    /// categories).
    NotUnderstand5 { prompt_version: String },
    /// llm.yaml has no batch section: batch replays are off.
    NoBatchSection,
    /// quality.yaml still quarantines ads.
    GateQuarantinesAds,
}

impl fmt::Display for Unmet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unmet::LlmOff(why) => write!(f, "the LLM is off ({why})"),
            Unmet::NotUnderstand5 { prompt_version } => write!(
                f,
                "llm.yaml asks with {prompt_version}, not understand/5: set tasks.understand.prompt: '5' once its eval has passed"
            ),
            Unmet::NoBatchSection => {
                write!(f, "llm.yaml has no batch section (batch: {{price_share: 0.5}})")
            }
            Unmet::GateQuarantinesAds => write!(
                f,
                "quality.yaml still quarantines ads: set ad.quarantine: false once understand/5's eval has passed"
            ),
        }
    }
}

/// llm.yaml as written, whether or not it switches the LLM on (the dry run reads its cap,
/// prices and prompt either way); the error says why it can't be read.
pub fn read_llm(path: &Path) -> Result<LlmSettings, String> {
    let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    LlmSettings::from_bytes(path, bytes).map_err(|err| err.to_string())
}

/// The preconditions of the real run that aren't met, in a fixed order (none: it may run).
pub fn unmet(llm: &Result<LlmSettings, String>, gate: &Gate) -> Vec<Unmet> {
    let mut unmet = Vec::new();
    match llm {
        Err(why) => unmet.push(Unmet::LlmOff(why.clone())),
        Ok(settings) if !settings.enabled => unmet.push(Unmet::LlmOff("llm.yaml: enabled is false".into())),
        Ok(settings) => {
            if !settings.lists_categories() {
                unmet.push(Unmet::NotUnderstand5 {
                    prompt_version: settings.understand_version(),
                });
            }
            if settings.batch.is_none() {
                unmet.push(Unmet::NoBatchSection);
            }
        }
    }
    if gate.quarantines_ads() {
        unmet.push(Unmet::GateQuarantinesAds);
    }
    unmet
}

/// Why the backfill could not be planned or run.
#[derive(Debug, thiserror::Error)]
pub enum BackfillError {
    #[error("the backfill can't run yet: {}; `observe-pipeline backfill dry-run` shows the counts and cost meanwhile",
        .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))]
    Unmet(Vec<Unmet>),
    #[error(
        "today's LLM spending ({spent:.4} US$) and the backfill's estimated cost ({estimate:.4} US$) pass the daily cap ({cap} US$): run one part at a time (--part), or one source (--source), on different days"
    )]
    Budget { spent: f64, estimate: f64, cap: f64 },
    #[error(
        "{0} of the backfill's items are in batches not collected yet: run `observe-pipeline batch collect` first"
    )]
    Pending(usize),
    #[error("{0} questions in one part: more than one batch takes; run it per source (--source)")]
    TooMany(usize),
    #[error(
        "{0} questions and no live understand call of the model to estimate their cost from: run the live pipeline with understand/5 for a while first"
    )]
    NoCostBasis(usize),
    #[error("item {raw_item_id}: {error}")]
    Item { raw_item_id: i64, error: String },
    #[error("cannot load the configuration: {0}")]
    Config(String),
    #[error("part {selection} not sent{}: {error}",
        if .sent.is_empty() { String::new() } else { format!(" (sent before it: {})", .sent.join(", ")) })]
    Part {
        selection: Selection,
        /// The parts sent before it, as [`Sent`] displays them.
        sent: Vec<String>,
        error: crate::batch::BatchError,
    },
    #[error(transparent)]
    Replay(#[from] crate::replay::ReplayError),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// Which items: one source or all, which parts (all three when none is named), and from when
/// (`None`: [`DAYS`] × 24 h before now).
#[derive(Debug, Clone, Default)]
pub struct Options<'a> {
    pub source_id: Option<&'a str>,
    pub parts: &'a [Selection],
    pub since: Option<DateTime<Utc>>,
}

impl Options<'_> {
    fn since(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.since.unwrap_or(now - Duration::days(DAYS))
    }

    fn parts(&self) -> Vec<Selection> {
        if self.parts.is_empty() {
            Selection::ALL.to_vec()
        } else {
            Selection::ALL
                .into_iter()
                .filter(|s| self.parts.contains(s))
                .collect()
        }
    }
}

/// One part of the dry run.
#[derive(Debug, Clone, PartialEq)]
pub struct PartPlan {
    pub selection: Selection,
    /// The items it would replay now.
    pub items: usize,
    /// The questions it would send (`None`: not counted, see [`Plan::not_counted`]): items a
    /// person answered, a rule decides or the gate flagged ask nothing. An item of `ad_only`
    /// the duplicate detector then finds to be a copy is asked anyway: an upper bound.
    pub questions: Option<usize>,
    /// Its items already in a batch not collected yet (the run refuses them).
    pub waiting: usize,
}

/// The dry run: what the backfill would do now, and what is missing for it to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Inbox rows first seen in `since..until`.
    pub since: DateTime<Utc>,
    pub until: DateTime<Utc>,
    pub source_id: Option<String>,
    pub parts: Vec<PartPlan>,
    pub unmet: Vec<Unmet>,
    /// The prompt version the questions were counted for (`understand/5` when llm.yaml asks
    /// an older one), and why they weren't when `None`.
    pub counted_with: Option<String>,
    pub not_counted: Option<String>,
    /// What one question costs live, and what that comes from (`None`: no live call of the
    /// model at all; the run is then refused).
    pub cost_basis: Option<crate::batch::CostBasis>,
    /// The batch price share (llm.yaml's; 1, the live price, without a batch section).
    pub price_share: f64,
    /// Today's spending so far, batches not collected yet included.
    pub spent_today_usd: f64,
    /// llm.yaml's daily cap, when it can be read.
    pub cap_usd: Option<f64>,
}

impl Plan {
    /// Every part's questions, when all were counted.
    pub fn questions(&self) -> Option<usize> {
        self.parts.iter().map(|p| p.questions).sum()
    }

    /// The estimated cost of every question, as `batch submit` estimates it (the cost basis
    /// times the price share); `None` when the questions weren't counted, or there are some
    /// and no cost basis.
    pub fn estimate_usd(&self) -> Option<f64> {
        let questions = self.questions()?;
        if questions == 0 {
            return Some(0.0);
        }
        #[allow(clippy::cast_precision_loss)] // a count of items
        self.cost_basis
            .as_ref()
            .map(|b| b.per_question_usd * self.price_share * questions as f64)
    }

    /// Whether the estimate fits within what is left of today's cap (`None`: unknown).
    pub fn fits(&self) -> Option<bool> {
        let (cap, estimate) = (self.cap_usd?, self.estimate_usd()?);
        Some(self.spent_today_usd < cap && self.spent_today_usd + estimate <= cap)
    }

    pub fn waiting(&self) -> usize {
        self.parts.iter().map(|p| p.waiting).sum()
    }

    /// Why the run would refuse this plan, its preconditions aside (checked before it is
    /// made): items in batches not collected yet, a part past one batch, questions with no
    /// cost basis (`batch submit` would send them at an estimate of 0, out of the cap's
    /// reach), or an estimate past what is left of today's cap.
    pub fn refusal(&self) -> Option<BackfillError> {
        if self.waiting() > 0 {
            return Some(BackfillError::Pending(self.waiting()));
        }
        if let Some(n) = self
            .parts
            .iter()
            .filter_map(|p| p.questions)
            .find(|&n| n > crate::batch::MAX_REQUESTS)
        {
            return Some(BackfillError::TooMany(n));
        }
        let questions = self.questions().unwrap_or(0);
        if questions > 0 && self.cost_basis.is_none() {
            return Some(BackfillError::NoCostBasis(questions));
        }
        match (self.fits(), self.cap_usd) {
            (Some(false), Some(cap)) => Some(BackfillError::Budget {
                spent: self.spent_today_usd,
                estimate: self.estimate_usd().unwrap_or(0.0),
                cap,
            }),
            _ => None,
        }
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "categories backfill, dry run: {} inbox rows first seen {} .. {}",
            self.source_id.as_deref().unwrap_or("every source's"),
            self.since.to_rfc3339(),
            self.until.to_rfc3339()
        )?;
        match (&self.counted_with, &self.not_counted) {
            (Some(prompt), _) => writeln!(f, "questions counted as {prompt} would ask them")?,
            (None, Some(why)) => writeln!(f, "questions not counted: {why}")?,
            (None, None) => {}
        }
        writeln!(
            f,
            "{:<12} {:<12} {:>8} {:>10} {:>9}",
            "part", "replay from", "items", "questions", "waiting"
        )?;
        let count = |n: Option<usize>| n.map_or_else(|| "?".to_string(), |n| n.to_string());
        for part in &self.parts {
            writeln!(
                f,
                "{:<12} {:<12} {:>8} {:>10} {:>9}",
                part.selection.as_str(),
                part.selection.stage(),
                part.items,
                count(part.questions),
                part.waiting
            )?;
        }
        writeln!(
            f,
            "{:<12} {:<12} {:>8} {:>10} {:>9}",
            "total",
            "",
            self.parts.iter().map(|p| p.items).sum::<usize>(),
            count(self.questions()),
            self.waiting()
        )?;
        match (self.estimate_usd(), &self.cost_basis) {
            (Some(estimate), Some(basis)) => writeln!(
                f,
                "estimated cost: {estimate:.4} US$ ({basis}; × {} for the batch price). Not in it: \
                 live calls for items asked again after a context request",
                self.price_share
            )?,
            (Some(estimate), None) => writeln!(f, "estimated cost: {estimate:.4} US$ (no question)")?,
            (None, _) if self.questions().is_none() => {
                writeln!(f, "estimated cost: unknown (questions not counted)")?;
            }
            (None, _) => writeln!(
                f,
                "estimated cost: unknown (no live understand call of the model to go by): the run is refused"
            )?,
        }
        match (self.cap_usd, self.fits()) {
            (Some(cap), Some(fits)) => writeln!(
                f,
                "today's spending {:.4} US$ of the {cap} US$ cap: the backfill {} within it",
                self.spent_today_usd,
                if fits { "fits" } else { "does NOT fit" }
            )?,
            (Some(cap), None) => writeln!(
                f,
                "today's spending {:.4} US$ of the {cap} US$ cap",
                self.spent_today_usd
            )?,
            (None, _) => writeln!(
                f,
                "today's spending {:.4} US$; the cap is unknown (llm.yaml unreadable)",
                self.spent_today_usd
            )?,
        }
        if self.unmet.is_empty() {
            writeln!(
                f,
                "preconditions: all met; `observe-pipeline backfill run` would send it"
            )
        } else {
            writeln!(f, "preconditions not met (the run is refused until they are):")?;
            for unmet in &self.unmet {
                writeln!(f, "  - {unmet}")?;
            }
            Ok(())
        }
    }
}

/// What [`Backfill::run`] did with one part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub selection: Selection,
    pub submitted: crate::batch::Submitted,
}

impl fmt::Display for Sent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.submitted {
            crate::batch::Submitted::Sent { batch_id, requests } => {
                write!(
                    f,
                    "{}: batch {batch_id} sent with {requests} questions",
                    self.selection
                )
            }
            crate::batch::Submitted::Replayed { reset } => write!(
                f,
                "{}: no question for the LLM; replayed from {} at once ({reset} items reset)",
                self.selection,
                self.selection.stage()
            ),
        }
    }
}

/// The pipeline, the understand stage, the gate and llm.yaml, as the workers load them.
pub struct Backfill {
    pub pipeline: crate::runner::Pipeline,
    pub understand: crate::stages::Understand,
    pub gate: Gate,
    pub llm: Result<LlmSettings, String>,
}

impl Backfill {
    pub fn load(config_dir: &Path) -> Result<Backfill, BackfillError> {
        let config = |err: &dyn fmt::Display| BackfillError::Config(err.to_string());
        let quality = config_dir.join("quality.yaml");
        Ok(Backfill {
            pipeline: crate::runner::Pipeline::with_config(config_dir).map_err(|e| config(&e))?,
            understand: crate::stages::Understand::load(
                &config_dir.join("engine.yaml"),
                &config_dir.join("categories.yaml"),
                &config_dir.join("sources.yaml"),
                &config_dir.join("llm.yaml"),
            )
            .map_err(|e| config(&e))?
            // ad_only's questions carry the signals the gate gives now, as the re-gated
            // items will: with a quality.yaml edited since, the stored ones would ask another
            // question than the stage will, and its paid answer wouldn't be found.
            .regating(Gate::from_file(&quality).map_err(|e| config(&e))?),
            gate: Gate::from_file(&quality).map_err(|e| config(&e))?,
            llm: read_llm(&config_dir.join("llm.yaml")),
        })
    }

    pub fn unmet(&self) -> Vec<Unmet> {
        unmet(&self.llm, &self.gate)
    }

    fn range<'a>(
        selection: Selection,
        options: &Options<'a>,
        reason: &'a str,
        now: DateTime<Utc>,
    ) -> crate::replay::ReplayRange<'a> {
        crate::replay::ReplayRange {
            stage: selection.stage(),
            source_id: options.source_id,
            since: options.since(now),
            until: Some(now),
            reason,
            selection: Some(crate::replay::Subset::Part(selection)),
        }
    }

    /// The dry run: each part's items and questions, the estimated cost against today's cap,
    /// and the preconditions not met. It sends nothing and changes nothing, and runs whatever
    /// the preconditions: the questions are counted as `understand/5` would ask them even
    /// while llm.yaml asks an older prompt (llm.yaml must be readable, on or off).
    pub async fn plan(
        &self,
        pool: &PgPool,
        options: &Options<'_>,
        now: DateTime<Utc>,
    ) -> Result<Plan, BackfillError> {
        // The settings to count questions with: understand/5's when llm.yaml asks older.
        let counting: Result<LlmSettings, String> = match &self.llm {
            Err(why) => Err(format!("llm.yaml can't be read ({why})")),
            Ok(settings) if settings.lists_categories() => Ok(settings.clone()),
            Ok(settings) => settings
                .with_understand(None, None, Some("5"))
                .map_err(|err| format!("understand/5 can't be loaded ({err})")),
        };
        let mut parts = Vec::new();
        for selection in options.parts() {
            let range = Self::range(selection, options, "categories backfill (dry run)", now);
            let items = crate::replay::items(&self.pipeline, pool, &range).await?;
            let waiting = crate::batch::waiting(pool, &items)
                .await?
                .iter()
                .map(|(_, n)| n)
                .sum();
            let questions = match &counting {
                Ok(settings) => Some(self.questions(pool, settings, &items, now).await?.len()),
                Err(_) => None,
            };
            parts.push(PartPlan {
                selection,
                items: items.len(),
                questions,
                waiting,
            });
        }
        // As `batch submit` will estimate each part: the prompt it will ask (understand/5).
        let cost_basis = match &counting {
            Ok(settings) => {
                crate::batch::cost_basis(pool, &settings.understand.model, &settings.understand_version())
                    .await?
            }
            Err(_) => None,
        };
        let settings = self.llm.as_ref().ok();
        Ok(Plan {
            since: options.since(now),
            until: now,
            source_id: options.source_id.map(String::from),
            parts,
            unmet: self.unmet(),
            counted_with: counting.as_ref().ok().map(LlmSettings::understand_version),
            not_counted: counting.err(),
            cost_basis,
            price_share: settings
                .and_then(|s| s.batch.as_ref())
                .map_or(1.0, |b| b.price_share),
            spent_today_usd: crate::llm::spent_today(pool, now).await?,
            cap_usd: settings.map(|s| s.daily_spend_cap_usd),
        })
    }

    /// The items of `items` the understand stage would ask the LLM about now.
    async fn questions(
        &self,
        pool: &PgPool,
        settings: &LlmSettings,
        items: &[i64],
        now: DateTime<Utc>,
    ) -> Result<Vec<i64>, BackfillError> {
        let mut conn = pool.acquire().await?;
        let mut asked = Vec::new();
        for &raw_item_id in items {
            let question = self
                .understand
                .question(&mut conn, settings, raw_item_id, now)
                .await
                .map_err(|err| BackfillError::Item {
                    raw_item_id,
                    error: err.to_string(),
                })?;
            if question.is_some() {
                asked.push(raw_item_id);
            }
        }
        Ok(asked)
    }

    /// The real run: refused unless every precondition is met, no item is in a batch not
    /// collected yet, and the whole backfill's estimate fits within what is left of today's
    /// cap; then each part is sent as a batch replay (a part with no question replays at
    /// once; a part with no item is left out). `batch collect` replays the parts sent once
    /// their answers are in.
    pub async fn run(
        &self,
        pool: &PgPool,
        client: &crate::llm::ClaudeClient,
        options: &Options<'_>,
        clock: &dyn crate::clock::Clock,
    ) -> Result<Vec<Sent>, BackfillError> {
        let unmet = self.unmet();
        if !unmet.is_empty() {
            return Err(BackfillError::Unmet(unmet));
        }
        let now = clock.now();
        let plan = self.plan(pool, options, now).await?;
        if let Some(refused) = plan.refusal() {
            return Err(refused);
        }
        let mut sent: Vec<Sent> = Vec::new();
        for part in plan.parts.iter().filter(|p| p.items > 0) {
            let reason = format!("categories backfill (K.5): {}", part.selection);
            let range = Self::range(part.selection, options, &reason, now);
            match crate::batch::submit(&self.pipeline, &self.understand, pool, client, &range, clock).await {
                Ok(submitted) => sent.push(Sent {
                    selection: part.selection,
                    submitted,
                }),
                Err(error) => {
                    return Err(BackfillError::Part {
                        selection: part.selection,
                        sent: sent.iter().map(ToString::to_string).collect(),
                        error,
                    });
                }
            }
        }
        Ok(sent)
    }
}
