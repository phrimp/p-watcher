//! The story assembler stage (pipeline spec, "Story assembler"; slice 2.9): every resolved
//! item joins a story or founds one (resolved → assembled | in_review).
//!
//! 1. An item whose places are all outside the city is in no story.
//! 2. Candidates: live stories of a compatible category whose reports are within the time
//!    window of the item, that share a place with it (site, segment or area) or have a
//!    point within `near_m` of one of its points. An item with no place in the city is
//!    compared with the city-wide stories (no place either) instead.
//! 3. The item's text is compared with each candidate's latest members (character trigrams);
//!    the best candidate decides: the same story at or above the band's `same`, a new story
//!    below its `new`, and in between `same_story` decides about that pair:
//!    a remembered judgement (a rule of kind `judgement`: a person's answer for the pair),
//!    a person's answer to this item's question, the LLM's earlier answer for the pair,
//!    the LLM (when llm.yaml has the task), else a person (the item waits in `in_review`).
//! 4. The story's counts and lifecycle are worked out again from its members.
//!
//! Versions of one post (an edited article or post: same source and external id): the newest
//! one assembled stands for the post. It takes over the story of the latest earlier version
//! in a story of its group (whatever its text or places say now), else it is assembled as
//! above; the earlier versions leave their story and their publication (`superseded`, in no
//! story). A version assembled after a newer one is `superseded` straight away.
//!
//! Only news items share stories (docs/specs/categories.md, "Story assembly, lifetimes and
//! publishing"): a `whats_on` or `classified` item founds a story of its own, with no
//! candidates; its reposts (its duplicates) are its later reports, which the duplicate
//! detector brings in ([`reposts_changed`]). A story's lifetime counts by its group
//! ([`crate::stories::story_lifecycle`]).
//!
//! Stories are assembled one item at a time across workers (a transaction lock), so two
//! reports of one happening can't each found a story.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use crate::fallback::{Fallback, Fell};
use crate::llm::Reply;
use crate::reload::Reloading;
use crate::stage::{Done, Item, Stage, StageError};
use crate::state::State;
use crate::stories::{Band, Member, StorySettings, similarity, trigrams};

/// `assemble-2`: stories by group (slice K.4). `assemble-3`: the newest version of a post
/// takes over its earlier version's story; an earlier one is `superseded` (in no story).
pub const ASSEMBLE_VERSION: &str = "assemble-3";
const TASK: &str = "same_story";
/// `story_items.joined_by` of an item version a newer version of its post stands in for.
pub const SUPERSEDED: &str = "superseded";
/// How many of a story's latest reports a same-story question shows.
const REPORTS_SHOWN: i64 = 5;
/// How much of the item's text a question shows.
const TEXT_SHOWN: usize = 600;

/// A `same_story` answer (a person's or the LLM's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Judgement {
    pub answer: Answer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    /// The item reports the story's happening.
    Same,
    Different,
}

impl Judgement {
    /// An answer as JSON, checked.
    pub fn from_answer(value: &serde_json::Value) -> Result<Judgement, String> {
        serde_json::from_value(value.clone()).map_err(|e| format!("not a same_story answer: {e}"))
    }

    /// Whether it says the item belongs to the story.
    pub fn same(&self) -> bool {
        self.answer == Answer::Same
    }
}

/// A stored judgement (a rule's output, a person's answer, an example) read back: same?
fn stored_same(value: &serde_json::Value, what: &str) -> Result<bool, StageError> {
    Judgement::from_answer(value)
        .map(|j| j.same())
        .map_err(|e| StageError::new(format!("stored {what}: {e}")))
}

/// The judgement's JSON schema (structured output).
pub fn judgement_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "answer": {"type": "string", "enum": ["same", "different"]},
            "confidence": {"type": "number"}
        },
        "required": ["answer", "confidence"],
        "additionalProperties": false
    })
}

/// Reads a judgement response.
pub fn parse_judgement(response: &serde_json::Value) -> Reply<Judgement> {
    let (text, fields, confidence) = match crate::llm::read_answer(response) {
        Ok(read) => read,
        Err(reply) => return reply,
    };
    match Judgement::from_answer(&fields) {
        Ok(judgement) => Reply::Answer(judgement, confidence),
        Err(problem) => Reply::Invalid(text, problem),
    }
}

/// The key of a pair of items: their folded texts' hashes, in order, so the same two texts
/// are one pair whichever came first. A remembered judgement and the LLM's answer are kept
/// under it.
pub fn pair_key(a: &str, b: &str) -> String {
    let hash = |text: &str| -> String {
        Sha256::digest(text.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let (a, b) = (hash(a), hash(b));
    if a <= b {
        format!("{a}|{b}")
    } else {
        format!("{b}|{a}")
    }
}

fn judgement_id(key: &str) -> String {
    format!("judgement:{key}")
}

/// The item being assembled.
struct Assembling<'a> {
    item: &'a Item,
    /// The category list in force for this item, and the stage version that goes with it.
    categories: std::sync::Arc<crate::categories::Categories>,
    version: String,
    category: String,
    summary: String,
    folded: String,
    display: String,
    source_id: String,
    trust: &'static str,
    time: DateTime<Utc>,
}

/// A candidate story, with its best-matching member.
struct Candidate {
    story_id: i64,
    category: String,
    summary: String,
    score: f64,
    member_text: String,
}

/// What `same_story` said, and who said it; or a question for a person.
enum Said {
    Answered {
        same: bool,
        by: String,
    },
    /// For a person: why, the question, the LLM's suggestion, and the pair it is about.
    Ask {
        reason: &'static str,
        question: serde_json::Value,
        suggestion: Option<serde_json::Value>,
        pair: String,
    },
}

pub struct Assemble {
    settings: StorySettings,
    /// Lifetimes and time windows per category.
    categories: crate::categories::CategoryFile,
    sources: Reloading<crate::sources::Registry, crate::sources::SourcesError>,
    fallback: Fallback,
    version: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AssembleSetupError {
    #[error(transparent)]
    Settings(#[from] crate::stories::StoriesConfigError),
    #[error(transparent)]
    Categories(#[from] crate::reload::LoadError<crate::categories::CategoriesError>),
    #[error("{0}")]
    Unlisted(String),
    #[error(transparent)]
    Sources(#[from] crate::reload::LoadError<crate::sources::SourcesError>),
    #[error("cannot set up the HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

/// The data of a same-story question for the LLM: the item and the story's latest reports,
/// masked and escaped.
/// `item_text` is already masked ([`excerpt`]); the summaries are masked here.
pub fn story_block(item_summary: &str, item_text: &str, story_summary: &str, reports: &[Report]) -> String {
    let clean = |text: &str| crate::llm::escape_tags(&crate::normalize::mask_personal(text));
    let mut block = format!(
        "<item>\nsummary: {}\ntext: {}\n</item>\n<story>\nsummary: {}\n",
        clean(item_summary),
        crate::llm::escape_tags(item_text),
        clean(story_summary)
    );
    for report in reports {
        block.push_str(&format!(
            "- {} | {}\n",
            report.time.format("%Y-%m-%d %H:%M"),
            clean(&report.summary)
        ));
    }
    block.push_str("</story>");
    block
}

/// One of a story's reports, as a question shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub source_id: String,
    pub time: DateTime<Utc>,
    pub summary: String,
}

/// What a same-story question (to the LLM, or a person) shows of an item's text: its first
/// characters, masked first and cut before a token the limit would split, so no part of a
/// phone number or email is left at the cut.
pub fn shown_text(text: &str) -> String {
    excerpt(text, TEXT_SHOWN)
}

fn excerpt(text: &str, chars: usize) -> String {
    let masked = crate::normalize::mask_personal(text);
    crate::normalize::truncate_masked(&masked, chars).to_string()
}

impl Assemble {
    /// The stage version also carries the category list's hash (`+<hash>`, see
    /// [`Stage::version`]): lifetimes and windows live there.
    pub fn load(
        stories_yaml: &std::path::Path,
        categories_yaml: &std::path::Path,
        sources_yaml: &std::path::Path,
        llm_yaml: &std::path::Path,
    ) -> Result<Assemble, AssembleSetupError> {
        let settings = StorySettings::from_file(stories_yaml)?;
        let categories = crate::categories::CategoryFile::load(categories_yaml)?;
        if let Some(unlisted) = settings
            .compatible_ids()
            .find(|id| !categories.current().contains(id))
        {
            return Err(AssembleSetupError::Unlisted(format!(
                "{}: compatible: {unlisted:?} is not in {}",
                stories_yaml.display(),
                categories_yaml.display()
            )));
        }
        let version = format!("{ASSEMBLE_VERSION}+{}", settings.hash);
        Ok(Assemble {
            settings,
            categories,
            sources: Reloading::load(sources_yaml, crate::sources::Registry::from_bytes)?,
            fallback: Fallback::new(TASK, llm_yaml)?,
            version,
        })
    }

    /// The live stories the item may belong to, best match first: by place, or city-wide
    /// for an item with no place.
    async fn candidates(
        &self,
        conn: &mut PgConnection,
        a: &Assembling<'_>,
        places: &[String],
    ) -> Result<Vec<Candidate>, StageError> {
        type Row = (i64, String, String, DateTime<Utc>, DateTime<Utc>, DateTime<Utc>);
        let compatible = self.settings.compatible(&a.category);
        let widest = a.categories.widest_window().num_seconds();
        let rows: Vec<Row> = if places.is_empty() {
            sqlx::query_as(
                "SELECT s.id, s.category, s.summary, s.first_seen, s.last_seen, s.expires_at
                   FROM pipeline.stories s
                  WHERE NOT s.placed AND s.category = ANY($1)
                    AND $2 >= s.first_seen - $3 * interval '1 second'
                    AND $2 <= s.last_seen + $3 * interval '1 second'",
            )
            .bind(&compatible)
            .bind(a.time)
            .bind(widest)
            .fetch_all(&mut *conn)
            .await?
        } else {
            sqlx::query_as(
                "SELECT DISTINCT s.id, s.category, s.summary, s.first_seen, s.last_seen, s.expires_at
                   FROM pipeline.stories s
                   JOIN pipeline.story_items si ON si.story_id = s.id
                   JOIN pipeline.mentions m ON m.raw_item_id = si.raw_item_id
                        AND m.outcome = 'place' AND m.role <> 'reference'
                   JOIN pipeline.places p ON p.id = m.place_id
                  WHERE s.category = ANY($2)
                    AND $3 >= s.first_seen - $4 * interval '1 second'
                    AND $3 <= s.last_seen + $4 * interval '1 second'
                    AND (p.id = ANY($1) OR (p.kind = 'point' AND EXISTS (
                         SELECT 1 FROM pipeline.places q
                          WHERE q.id = ANY($1) AND q.kind = 'point' AND ST_DWithin(p.geom, q.geom, $5))))",
            )
            .bind(places)
            .bind(&compatible)
            .bind(a.time)
            .bind(widest)
            .bind(self.settings.near_m)
            .fetch_all(&mut *conn)
            .await?
        };
        // Live at the item's time, and within its own category's window.
        let live: Vec<Row> = rows
            .into_iter()
            .filter(|(_, category, _, first, last, expires)| {
                let window = a.categories.window(category);
                a.time >= *first - window && a.time <= *last + window && a.time < *expires
            })
            .collect();
        if live.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = live.iter().map(|row| row.0).collect();
        let members: Vec<(i64, String)> = sqlx::query_as(
            "SELECT si.story_id, n.folded_text FROM pipeline.story_items si
               JOIN pipeline.normalized_items n ON n.raw_item_id = si.raw_item_id
              WHERE si.story_id = ANY($1)
              ORDER BY si.story_id, si.item_time DESC, si.raw_item_id DESC",
        )
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?;
        // A u32 count fits a usize on every target we build for; saturating is harmless anyway.
        let compared = usize::try_from(self.settings.similarity.members_compared).unwrap_or(usize::MAX);
        let mut texts: HashMap<i64, Vec<String>> = HashMap::new();
        for (story_id, text) in members {
            let list = texts.entry(story_id).or_default();
            if list.len() < compared {
                list.push(text);
            }
        }
        let own = trigrams(&a.folded);
        let mut found: Vec<Candidate> = live
            .into_iter()
            .filter_map(|(story_id, category, summary, ..)| {
                let best = texts
                    .remove(&story_id)?
                    .into_iter()
                    .map(|text| (similarity(&own, &trigrams(&text)), text))
                    .max_by(|x, y| x.0.total_cmp(&y.0))?;
                Some(Candidate {
                    story_id,
                    category,
                    summary,
                    score: best.0,
                    member_text: best.1,
                })
            })
            .collect();
        found.sort_by(|x, y| y.score.total_cmp(&x.score).then(x.story_id.cmp(&y.story_id)));
        Ok(found)
    }

    /// `same_story` for the item and its best candidate.
    async fn judge(
        &self,
        conn: &mut PgConnection,
        a: &Assembling<'_>,
        candidate: &Candidate,
    ) -> Result<Said, StageError> {
        let key = pair_key(&a.folded, &candidate.member_text);
        // 1. A remembered judgement: a person's answer for this pair. (A question about the pair
        //    is only asked while there is none; should two items' questions about one pair be
        //    open together, the first answer decides both.)
        let rule: Option<serde_json::Value> = sqlx::query_scalar(
            "UPDATE pipeline.rules SET applied = applied + 1
              WHERE id = $1 AND task = 'same_story' AND kind = 'judgement' AND state = 'active'
              RETURNING output",
        )
        .bind(judgement_id(&key))
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(output) = rule {
            return Ok(Said::Answered {
                same: stored_same(&output, "judgement")?,
                by: judgement_id(&key),
            });
        }
        // 2. A person's answer to this item's question about the pair: remembered from now on.
        let answered: Option<(serde_json::Value, String)> = sqlx::query_as(
            "SELECT answer, answered_by FROM pipeline.review_queue
              WHERE task = 'same_story' AND raw_item_id = $1 AND signature = $2 AND answered_at IS NOT NULL
              ORDER BY answered_at DESC, id DESC LIMIT 1",
        )
        .bind(a.item.raw_item_id)
        .bind(&key)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some((answer, by)) = answered {
            let same = stored_same(&answer, "answer")?;
            sqlx::query(
                "INSERT INTO pipeline.rules (id, task, kind, scope_kind, match, output, confidence, state, provenance,
                     version, created_at, updated_at, approved_at)
                 VALUES ($1, 'same_story', 'judgement', 'global', $2, $3, 1, 'active', $4, 1, $5, $5, $5)
                 ON CONFLICT (id) DO UPDATE SET output = EXCLUDED.output, state = 'active',
                     provenance = EXCLUDED.provenance, version = pipeline.rules.version + 1,
                     updated_at = EXCLUDED.updated_at, approved_at = EXCLUDED.approved_at, retired_at = NULL",
            )
            .bind(judgement_id(&key))
            .bind(serde_json::json!({"pair": key}))
            .bind(&answer)
            .bind(serde_json::json!({"author": by, "raw_item_id": a.item.raw_item_id}))
            .bind(a.item.now)
            .execute(&mut *conn)
            .await?;
            return Ok(Said::Answered { same, by });
        }
        // 3. The LLM's earlier answer for the pair: no call again (and no rule by itself).
        let example: Option<(serde_json::Value, String)> = sqlx::query_as(
            "SELECT output, decided_by FROM pipeline.examples
              WHERE task = 'same_story' AND signature = $1 AND decided_by LIKE 'llm:%'
              ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(&key)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some((output, by)) = example {
            return Ok(Said::Answered {
                same: stored_same(&output, "example")?,
                by,
            });
        }
        // 4. The LLM, else a person.
        let reports: Vec<(String, DateTime<Utc>, String)> = sqlx::query_as(
            "SELECT si.source_id, si.item_time, u.summary FROM pipeline.story_items si
               JOIN pipeline.understandings u ON u.raw_item_id = si.raw_item_id
              WHERE si.story_id = $1 ORDER BY si.item_time DESC, si.raw_item_id DESC LIMIT $2",
        )
        .bind(candidate.story_id)
        .bind(REPORTS_SHOWN)
        .fetch_all(&mut *conn)
        .await?;
        let reports: Vec<Report> = reports
            .into_iter()
            .map(|(source_id, time, summary)| Report {
                source_id,
                time,
                summary,
            })
            .collect();
        let text = excerpt(&a.display, TEXT_SHOWN);
        let question = serde_json::json!({
            "story_id": candidate.story_id,
            "similarity": candidate.score,
            "item": {"source": a.source_id, "time": a.time, "summary": a.summary, "text": text},
            "story": {"category": candidate.category, "summary": candidate.summary, "reports": reports},
        });
        let user = story_block(&a.summary, &text, &candidate.summary, &reports);
        match self
            .fallback
            .decide(a.item, judgement_schema(), &user, parse_judgement)
            .await?
        {
            Fell::Sure {
                answer,
                confidence,
                by,
            } => {
                sqlx::query(
                    "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by, confidence, created_at)
                     VALUES ('same_story', $1, $2, $3, $4, $5, $6)",
                )
                .bind(a.item.raw_item_id)
                .bind(&key)
                .bind(serde_json::to_value(&answer).map_err(|e| StageError::new(format!("judgement: {e}")))?)
                .bind(&by)
                .bind(confidence)
                .bind(a.item.now)
                .execute(&mut *conn)
                .await?;
                Ok(Said::Answered {
                    same: answer.same(),
                    by,
                })
            }
            Fell::Ask { reason, suggestion } => Ok(Said::Ask {
                reason,
                question,
                suggestion,
                pair: key,
            }),
        }
    }

    /// Founds a story with the item as its only member; its id.
    async fn found(&self, conn: &mut PgConnection, a: &Assembling<'_>) -> Result<i64, StageError> {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO pipeline.stories (category, summary, state, placed, first_seen, last_seen, expires_at,
                 items, sources, spread, official, stage_version, created_at, updated_at)
             VALUES ($1, $2, 'emerging', false, $3, $3, $3, 1, 1, 0, false, $4, $5, $5)
             RETURNING id",
        )
        .bind(&a.category)
        .bind(&a.summary)
        .bind(a.time)
        .bind(&a.version)
        .bind(a.item.now)
        .fetch_one(&mut *conn)
        .await?;
        Ok(id)
    }

    /// Works a story out again from its members: deleted when it has none left.
    async fn refresh(
        &self,
        conn: &mut PgConnection,
        a: &Assembling<'_>,
        story_id: i64,
    ) -> Result<(), StageError> {
        refresh_story(conn, &a.categories, Some(&a.version), story_id, a.item.now).await?;
        Ok(())
    }

    async fn join(
        &self,
        conn: &mut PgConnection,
        a: &Assembling<'_>,
        story_id: Option<i64>,
        joined_by: &str,
        score: Option<f64>,
    ) -> Result<(), StageError> {
        sqlx::query(
            "INSERT INTO pipeline.story_items (raw_item_id, story_id, item_time, source_id, trust, joined_by, similarity,
                 stage_version, assembled_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(a.item.raw_item_id)
        .bind(story_id)
        .bind(a.time)
        .bind(&a.source_id)
        .bind(a.trust)
        .bind(joined_by)
        // A similarity in [0, 1]: f32 keeps it to the column's precision.
        .bind(score.map(|s| s as f32))
        .bind(&a.version)
        .bind(a.item.now)
        .execute(&mut *conn)
        .await?;
        if let Some(story_id) = story_id {
            self.refresh(conn, a, story_id).await?;
        }
        Ok(())
    }

    /// The item (joined already) stands for its post: its earlier versions leave.
    async fn supersede_older(
        &self,
        conn: &mut PgConnection,
        a: &Assembling<'_>,
        older: &[(i64, Option<i64>, Option<String>)],
    ) -> Result<(), StageError> {
        for (raw_item_id, ..) in older {
            supersede(conn, &a.categories, *raw_item_id, a.item.now).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Stage for Assemble {
    fn name(&self) -> &str {
        "assemble"
    }

    fn version(&self) -> String {
        format!("{}+{}", self.version, self.categories.current().hash)
    }

    fn input(&self) -> State {
        State::Resolved
    }

    fn outputs(&self) -> &[State] {
        &[State::Assembled, State::InReview]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        // One item at a time across workers: the candidates must include the story an
        // item assembled a moment ago.
        lock_stories(conn).await?;
        type Row = (String, String, String, String, String, DateTime<Utc>, String, i32);
        let row: Option<Row> = sqlx::query_as(
            "SELECT u.category, u.summary, n.folded_text, n.display_text, r.source_id,
                    coalesce(r.published_at, r.fetched_at), r.external_id, r.version
               FROM pipeline.understandings u
               JOIN pipeline.normalized_items n ON n.raw_item_id = u.raw_item_id
               JOIN ingest.raw_items r ON r.id = u.raw_item_id
              WHERE u.raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((category, summary, folded, display, source_id, time, external_id, post_version)) = row
        else {
            return Err(StageError::new(
                "no understanding or normalized text: replay from normalize",
            ));
        };
        // Defence: a group never published (flagged) is never put in a story.
        let Some(group) =
            crate::categories::group_of(&crate::categories::from_legacy(&category)).filter(|g| g.published())
        else {
            return Err(StageError::new(format!(
                "category {category}: its group is never published, so it is never assembled"
            )));
        };
        let trust = self.sources.get(item.now).trust(&source_id);
        let categories = self.categories.get(conn, item.now).await;
        let version = format!("{}+{}", self.version, categories.hash);
        let a = Assembling {
            item,
            categories,
            version,
            category,
            summary,
            folded,
            display,
            source_id,
            trust,
            time,
        };
        // A replay: the item leaves the story it was in.
        let previous: Option<Option<i64>> =
            sqlx::query_scalar("DELETE FROM pipeline.story_items WHERE raw_item_id = $1 RETURNING story_id")
                .bind(item.raw_item_id)
                .fetch_optional(&mut *conn)
                .await?;
        if let Some(Some(story_id)) = previous {
            self.refresh(conn, &a, story_id).await?;
        }
        // Other versions of the same post (an edited article or post): the newest one
        // assembled stands for the post. One already assembled after this one leaves this
        // one out of date: in no story, never published.
        let newer: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pipeline.story_items si JOIN ingest.raw_items r ON r.id = si.raw_item_id
                             WHERE r.source_id = $1 AND r.external_id = $2 AND r.version > $3)",
        )
        .bind(&a.source_id)
        .bind(&external_id)
        .bind(post_version)
        .fetch_one(&mut *conn)
        .await?;
        if newer {
            self.join(conn, &a, None, SUPERSEDED, None).await?;
            crate::review::withdraw(conn, TASK, item.raw_item_id, item.now).await?;
            return Ok(Done::new(State::Assembled, a.version.as_str()));
        }
        // Earlier versions in a story or published: this one takes over (below).
        let older: Vec<(i64, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT si.raw_item_id, si.story_id, s.category
               FROM pipeline.story_items si
               JOIN ingest.raw_items r ON r.id = si.raw_item_id
               LEFT JOIN pipeline.stories s ON s.id = si.story_id
              WHERE r.source_id = $1 AND r.external_id = $2 AND r.version < $3 AND si.joined_by <> $4
              ORDER BY r.version DESC",
        )
        .bind(&a.source_id)
        .bind(&external_id)
        .bind(post_version)
        .bind(SUPERSEDED)
        .fetch_all(&mut *conn)
        .await?;
        let mentions: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT role, outcome, place_id FROM pipeline.mentions WHERE raw_item_id = $1 AND role <> 'reference'",
        )
        .bind(item.raw_item_id)
        .fetch_all(&mut *conn)
        .await?;
        let elsewhere =
            !mentions.is_empty() && mentions.iter().all(|(_, outcome, _)| outcome == "not_in_city");
        if elsewhere {
            self.join(conn, &a, None, "not_in_city", None).await?;
            self.supersede_older(conn, &a, &older).await?;
            crate::review::withdraw(conn, TASK, item.raw_item_id, item.now).await?;
            return Ok(Done::new(State::Assembled, a.version.as_str()));
        }
        let mut places: Vec<String> = mentions.into_iter().filter_map(|(_, _, place)| place).collect();
        places.sort();
        places.dedup();
        let band: Band = if places.is_empty() {
            self.settings.similarity.city
        } else {
            self.settings.similarity.placed
        };
        // Only news items share stories: a listing or something to go to is a story of its
        // own (its reposts are its duplicates, which refresh it).
        // The story of the latest earlier version, when it is of this item's group: the
        // new version takes it over, whatever its text or places say now.
        let taken_over = older.iter().find_map(|(_, story_id, category)| {
            let story_group =
                crate::categories::group_of(&crate::categories::from_legacy(category.as_deref()?));
            story_id.filter(|_| story_group == Some(group))
        });
        let candidates = if taken_over.is_none() && group.assembled() {
            self.candidates(conn, &a, &places).await?
        } else {
            Vec::new()
        };
        let (story_id, joined_by, score) = match candidates.first() {
            _ if taken_over.is_some() => (taken_over, "version".to_string(), None),
            Some(best) if best.score >= band.same => {
                (Some(best.story_id), "text".to_string(), Some(best.score))
            }
            Some(best) if best.score >= band.new => match self.judge(conn, &a, best).await? {
                Said::Answered { same: true, by } => (Some(best.story_id), by, Some(best.score)),
                // A story of its own, and who said it isn't the candidate's.
                Said::Answered { same: false, by } => (None, format!("founded|{by}"), Some(best.score)),
                Said::Ask {
                    reason,
                    question,
                    suggestion,
                    pair: signature,
                } => {
                    let ask = crate::review::Ask {
                        task: TASK,
                        raw_item_id: item.raw_item_id,
                        signature: &signature,
                        input: &question,
                        reason,
                        suggestion: suggestion.as_ref(),
                    };
                    crate::review::ask(conn, ask, item.now).await?;
                    return Ok(Done::new(State::InReview, a.version.as_str()));
                }
            },
            Some(best) => (None, "founded".to_string(), Some(best.score)),
            None => (None, "founded".to_string(), None),
        };
        let story_id = match story_id {
            Some(id) => id,
            None => self.found(conn, &a).await?,
        };
        self.join(conn, &a, Some(story_id), &joined_by, score).await?;
        self.supersede_older(conn, &a, &older).await?;
        crate::review::withdraw(conn, TASK, item.raw_item_id, item.now).await?;
        Ok(Done::new(State::Assembled, a.version.as_str()))
    }
}

/// Works a story out again from its members (its category and summary are its earliest
/// member's in the story's group: a story's group never changes, a member answered into
/// another group leaves it when it is assembled again): deleted, and recorded as `removed`
/// for clients, when it has none left. Outside news a member's duplicates (reposts) count
/// as its reports ([`crate::stories::story_lifecycle`]). `version`: the assemble version to
/// stamp it with, or `None` to keep its own (a member taken out by another stage). Whether
/// the story still exists.
pub async fn refresh_story(
    conn: &mut PgConnection,
    categories: &crate::categories::Categories,
    version: Option<&str>,
    story_id: i64,
    now: DateTime<Utc>,
) -> Result<bool, StageError> {
    type Row = (i64, DateTime<Utc>, String, String, String, String, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT si.raw_item_id, si.item_time, si.source_id, si.trust, u.status, u.category, u.summary
           FROM pipeline.story_items si
           JOIN pipeline.understandings u ON u.raw_item_id = si.raw_item_id
          WHERE si.story_id = $1
          ORDER BY si.item_time, si.raw_item_id",
    )
    .bind(story_id)
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        let removed = sqlx::query("DELETE FROM pipeline.stories WHERE id = $1")
            .bind(story_id)
            .execute(&mut *conn)
            .await?;
        // A story the read model may have shown: clients drop it.
        if removed.rows_affected() > 0 {
            sqlx::query(
                "INSERT INTO pipeline.story_changes (story_id, kind, changed_at) VALUES ($1, 'removed', $2)",
            )
            .bind(story_id)
            .bind(now)
            .execute(&mut *conn)
            .await?;
        }
        return Ok(false);
    }
    let held: Option<(String, String)> =
        sqlx::query_as("SELECT category, summary FROM pipeline.stories WHERE id = $1")
            .bind(story_id)
            .fetch_optional(&mut *conn)
            .await?;
    let group_of = |category: &str| crate::categories::group_of(&crate::categories::from_legacy(category));
    let held_group = held.as_ref().and_then(|(category, _)| group_of(category));
    let in_group = rows
        .iter()
        .find(|row| held_group.is_none() || group_of(&row.5) == held_group)
        .map(|row| (row.5.clone(), row.6.clone()));
    // No member left in its group (each answered into another, waiting to be assembled
    // again): it keeps what it holds.
    let Some((category, summary)) = in_group.or(held) else {
        return Err(StageError::new("a story with members has no category"));
    };
    let group = group_of(&category).unwrap_or(crate::categories::Group::News);
    let members: Vec<Member> = rows
        .iter()
        .map(|(raw_item_id, time, source_id, trust, status, ..)| Member {
            raw_item_id: *raw_item_id,
            time: *time,
            source_id: source_id.clone(),
            trust: trust.clone(),
            status: status.clone(),
        })
        .collect();
    let member_ids: Vec<i64> = members.iter().map(|m| m.raw_item_id).collect();
    let reposts: Vec<DateTime<Utc>> = if group.assembled() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            // Copies still accepted (being deduplicated) or duplicates: one quarantined on a
            // replay is no repost.
            "SELECT coalesce(r.published_at, r.fetched_at) FROM pipeline.duplicate_links d
               JOIN ingest.raw_items r ON r.id = d.raw_item_id
               JOIN pipeline.item_states cs ON cs.raw_item_id = d.raw_item_id
              WHERE d.canonical_raw_item_id = ANY($1) AND cs.state IN ('accepted', 'duplicate')",
        )
        .bind(&member_ids)
        .fetch_all(&mut *conn)
        .await?
    };
    let Some(life) =
        crate::stories::story_lifecycle(group, &members, &reposts, categories.lifetime(&category))
    else {
        return Err(StageError::new("a story with members has no lifecycle"));
    };
    let ids = member_ids;
    sqlx::query(
        "UPDATE pipeline.stories SET category = $2, summary = $3, state = $4,
             placed = EXISTS (SELECT 1 FROM pipeline.mentions m
                               WHERE m.raw_item_id = ANY($5) AND m.outcome = 'place' AND m.role <> 'reference'),
             first_seen = $6, last_seen = $7, confirmed_at = $8, resolving_since = $9, expires_at = $10,
             items = $11, sources = $12,
             spread = (SELECT count(*) FROM pipeline.duplicate_links d WHERE d.canonical_raw_item_id = ANY($5)),
             official = $13, stage_version = coalesce($14, stage_version), updated_at = $15
          WHERE id = $1",
    )
    .bind(story_id)
    .bind(&category)
    .bind(&summary)
    .bind(life.state)
    .bind(&ids)
    .bind(life.first_seen)
    .bind(life.last_seen)
    .bind(life.confirmed_at)
    .bind(life.resolving_since)
    .bind(life.expires_at)
    // Counts of one story's items: far below i32::MAX (saturating only guards the type).
    .bind(i32::try_from(members.len()).unwrap_or(i32::MAX))
    .bind(i32::try_from(life.sources).unwrap_or(i32::MAX))
    .bind(life.official)
    .bind(version)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(true)
}

/// Takes an item out of its story and its publication (the gate flagged it on a replay):
/// the story is worked out again from its other members, or removed when none is left;
/// clients see it updated, or removed when nothing published is left in it.
pub async fn withdraw_item(
    conn: &mut PgConnection,
    categories: &crate::categories::Categories,
    raw_item_id: i64,
    now: DateTime<Utc>,
) -> Result<(), StageError> {
    lock_stories(conn).await?;
    let published: Option<Option<i64>> =
        sqlx::query_scalar("DELETE FROM pipeline.published_items WHERE raw_item_id = $1 RETURNING story_id")
            .bind(raw_item_id)
            .fetch_optional(&mut *conn)
            .await?;
    let member: Option<Option<i64>> =
        sqlx::query_scalar("DELETE FROM pipeline.story_items WHERE raw_item_id = $1 RETURNING story_id")
            .bind(raw_item_id)
            .fetch_optional(&mut *conn)
            .await?;
    left_stories(conn, categories, member.flatten(), published.flatten(), now).await
}

/// A newer version of the post (`raw_item_id`'s, same source and external id) is assembled:
/// the older one leaves its story and its publication, and stays a member of no story as
/// `superseded` (so a replay of it, which finds the newer one, puts it nowhere again).
/// Under the assembler's lock.
async fn supersede(
    conn: &mut PgConnection,
    categories: &crate::categories::Categories,
    raw_item_id: i64,
    now: DateTime<Utc>,
) -> Result<(), StageError> {
    let published: Option<Option<i64>> =
        sqlx::query_scalar("DELETE FROM pipeline.published_items WHERE raw_item_id = $1 RETURNING story_id")
            .bind(raw_item_id)
            .fetch_optional(&mut *conn)
            .await?;
    let member: Option<Option<i64>> =
        sqlx::query_scalar("SELECT story_id FROM pipeline.story_items WHERE raw_item_id = $1")
            .bind(raw_item_id)
            .fetch_optional(&mut *conn)
            .await?;
    sqlx::query(
        "UPDATE pipeline.story_items SET story_id = NULL, joined_by = 'superseded', similarity = NULL
          WHERE raw_item_id = $1",
    )
    .bind(raw_item_id)
    .execute(&mut *conn)
    .await?;
    left_stories(conn, categories, member.flatten(), published.flatten(), now).await
}

/// An item left `member` (the story it was in) and `published` (the story it was published
/// under): each is worked out again, and clients see it updated, or removed when nothing
/// published is left in it.
async fn left_stories(
    conn: &mut PgConnection,
    categories: &crate::categories::Categories,
    member: Option<i64>,
    published: Option<i64>,
    now: DateTime<Utc>,
) -> Result<(), StageError> {
    let mut stories = vec![member, published];
    stories.dedup();
    for story_id in stories.into_iter().flatten() {
        let exists = if Some(story_id) == member {
            // Recorded as removed for clients when it is left with no member.
            refresh_story(conn, categories, None, story_id, now).await?
        } else {
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pipeline.stories WHERE id = $1)")
                .bind(story_id)
                .fetch_one(&mut *conn)
                .await?
        };
        if !exists {
            continue;
        }
        let still_shown: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pipeline.published_items WHERE story_id = $1)")
                .bind(story_id)
                .fetch_one(&mut *conn)
                .await?;
        // A shown story changed (a member left, published or not), or nothing of it is
        // shown any more.
        let kind = match (still_shown, Some(story_id) == published) {
            (true, _) => "updated",
            (false, true) => "removed",
            (false, false) => continue,
        };
        record_change(conn, story_id, kind, now).await?;
    }
    Ok(())
}

/// A copy of `original` was linked to it or unlinked (the duplicate detector), or quarantined
/// on a replay (the gate). Outside news a copy is a repost, a report of the original's
/// story: that story is worked out again (its last report, its expiry), and clients see it
/// `updated` when it is shown, live, and its last report or expiry changed. A news story is
/// left as it is: its copies count as spread when it is next worked out.
pub async fn reposts_changed(
    conn: &mut PgConnection,
    categories: &crate::categories::Categories,
    original: i64,
    now: DateTime<Utc>,
) -> Result<(), StageError> {
    lock_stories(conn).await?;
    type Row = (i64, String, DateTime<Utc>, DateTime<Utc>);
    let story: Option<Row> = sqlx::query_as(
        "SELECT s.id, s.category, s.last_seen, s.expires_at
           FROM pipeline.story_items si JOIN pipeline.stories s ON s.id = si.story_id
          WHERE si.raw_item_id = $1",
    )
    .bind(original)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((story_id, category, last_seen, expires_at)) = story else {
        return Ok(());
    };
    let one_item = crate::categories::group_of(&crate::categories::from_legacy(&category))
        .is_some_and(|g| !g.assembled());
    if !one_item || !refresh_story(conn, categories, None, story_id, now).await? {
        return Ok(());
    }
    let (shown, changed): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM pipeline.published_items WHERE story_id = s.id),
                s.expires_at > $2 AND (s.last_seen <> $3 OR s.expires_at <> $4)
           FROM pipeline.stories s WHERE s.id = $1",
    )
    .bind(story_id)
    .bind(now)
    .bind(last_seen)
    .bind(expires_at)
    .fetch_one(&mut *conn)
    .await?;
    if shown && changed {
        record_change(conn, story_id, "updated", now).await?;
    }
    Ok(())
}

/// Stories are worked out one item at a time across workers (the assembler's lock), also
/// by the stages that take an item out of its story or change its reposts. Lock order: the
/// duplicate detector's lock, then this one; nothing takes them the other way round.
async fn lock_stories(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('pipeline.assemble'))")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn record_change(
    conn: &mut PgConnection,
    story_id: i64,
    kind: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO pipeline.story_changes (story_id, kind, changed_at) VALUES ($1, $2, $3)")
        .bind(story_id)
        .bind(kind)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// `raw_item_id` was flagged (by the gate, or understanding), or understanding no longer
/// flags it; its duplicate links go:
/// - a copy no longer counts as spread on its original's story (worked out again, and
///   `updated` for clients when shown);
/// - an original's copies go back to the duplicate detector (reset as a replay from
///   `dedupe` resets them, and logged as one with `reason`, which names the stage), so one
///   of them becomes the original, or (its original still flagged) they are flagged as
///   its copies.
pub async fn release_duplicates(
    conn: &mut PgConnection,
    categories: &crate::categories::Categories,
    raw_item_id: i64,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), StageError> {
    lock_stories(conn).await?;
    let original: Option<i64> = sqlx::query_scalar(
        "DELETE FROM pipeline.duplicate_links WHERE raw_item_id = $1 RETURNING canonical_raw_item_id",
    )
    .bind(raw_item_id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(original) = original {
        let story: Option<Option<i64>> =
            sqlx::query_scalar("SELECT story_id FROM pipeline.story_items WHERE raw_item_id = $1")
                .bind(original)
                .fetch_optional(&mut *conn)
                .await?;
        if let Some(story_id) = story.flatten()
            && refresh_story(conn, categories, None, story_id, now).await?
        {
            let shown: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pipeline.published_items WHERE story_id = $1)",
            )
            .bind(story_id)
            .fetch_one(&mut *conn)
            .await?;
            if shown {
                record_change(conn, story_id, "updated", now).await?;
            }
        }
    }
    let copies: Vec<i64> = sqlx::query_scalar(
        "DELETE FROM pipeline.duplicate_links WHERE canonical_raw_item_id = $1 RETURNING raw_item_id",
    )
    .bind(raw_item_id)
    .fetch_all(&mut *conn)
    .await?;
    if !copies.is_empty() {
        let reset: Vec<i64> = sqlx::query_scalar(
            "UPDATE pipeline.item_states
                SET state = 'accepted', attempts = 0, transient_failures = 0, retry_at = NULL, last_error = NULL,
                    dead_stage = NULL,
                    stage_versions = stage_versions - ARRAY['dedupe', 'understand', 'resolve', 'assemble', 'publish'],
                    updated_at = $2
              WHERE raw_item_id = ANY($1) AND state IN ('duplicate', 'flagged')
          RETURNING raw_item_id",
        )
        .bind(&copies)
        .bind(now)
        .fetch_all(&mut *conn)
        .await?;
        sqlx::query(
            "INSERT INTO pipeline.replays (stage, source_id, since, until, reason, items, replayed_at)
             SELECT 'dedupe', r.source_id, r.first_seen_at, r.first_seen_at + interval '1 microsecond',
                    $2, 1, $3
               FROM ingest.raw_items r WHERE r.id = ANY($1)",
        )
        .bind(&reset)
        .bind(reason)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
