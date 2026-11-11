//! The place resolver stage (pipeline spec, "Place resolver"; slice 2.8): every mention of
//! an understood item resolved to a place, to "not in the city", or left unresolved.
//!
//! For each mention, in order:
//! 1. `reference` mentions (named to locate something else) are not resolved.
//! 2. An active alias (a rule of kind `alias`, task `pick_candidate`, keyed by the folded
//!    place text and district) answers at once: a place, not in the city, or none.
//! 3. A person's answer to this item's question about the mention (an example) is used,
//!    and becomes an alias.
//! 4. Places Text Search (cached). No result in the city's bounds: not in the city.
//!    Candidates that name the place and agree (within `same_place_within_m`): that place.
//! 5. Otherwise `pick_candidate`: the LLM, when llm.yaml has the task and the day's budget
//!    allows; a sure answer becomes an alias. Else a person is asked (one question per item
//!    at a time) and the item waits in `in_review`; the answer sends it back here.
//!
//! Places is off without credentials: mentions no alias answers stay unresolved, and the
//! item goes on (a replay resolves them once Places is on).

use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use crate::llm::{Asked, LlmConfig, LlmState, Reply};
use crate::places::{Candidate, Matched, PlacesClient, PlacesError, PlacesSettings};
use crate::stage::{Done, Item, Stage, StageError};
use crate::state::State;
use crate::understanding::Mention;

pub const RESOLVE_VERSION: &str = "resolve-1";
const TASK: &str = "pick_candidate";
/// How long the LLM calls pause after an outage.
const LLM_PAUSE: chrono::Duration = chrono::Duration::minutes(1);

/// A `pick_candidate` answer (a person's or the LLM's): `candidate` is 1-based.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pick {
    /// candidate | none (none of them: the place isn't on Places) | not_in_city
    pub answer: String,
    #[serde(default)]
    pub candidate: u32,
}

/// What a pick means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Candidate(usize),
    NoneOfThem,
    NotInCity,
}

impl Pick {
    /// An answer as JSON, checked against the number of candidates offered.
    pub fn from_answer(value: &serde_json::Value, offered: usize) -> Result<Pick, String> {
        let pick: Pick = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        pick.choice(offered)?;
        Ok(pick)
    }

    pub fn choice(&self, offered: usize) -> Result<Choice, String> {
        match self.answer.as_str() {
            "candidate" => {
                let n = usize::try_from(self.candidate).unwrap_or(0);
                if (1..=offered).contains(&n) {
                    Ok(Choice::Candidate(n - 1))
                } else {
                    Err(format!(
                        "candidate must be from 1 to {offered}, got {}",
                        self.candidate
                    ))
                }
            }
            "none" => Ok(Choice::NoneOfThem),
            "not_in_city" => Ok(Choice::NotInCity),
            other => Err(format!(
                "answer must be candidate, none or not_in_city, got {other:?}"
            )),
        }
    }
}

/// The pick answer's JSON schema (structured output).
pub fn pick_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "answer": {"type": "string", "enum": ["candidate", "none", "not_in_city"]},
            "candidate": {"type": "integer"},
            "confidence": {"type": "number"}
        },
        "required": ["answer", "candidate", "confidence"],
        "additionalProperties": false
    })
}

/// Reads a pick response, checked against the candidates offered.
pub fn parse_pick(response: &serde_json::Value, offered: usize) -> Reply<Pick> {
    let (text, fields, confidence) = match crate::llm::read_answer(response) {
        Ok(read) => read,
        Err(reply) => return reply,
    };
    match Pick::from_answer(&fields, offered) {
        Ok(pick) => Reply::Answer(pick, confidence),
        Err(problem) => Reply::Invalid(text, problem),
    }
}

/// The data of a pick question: the mention (with the item's summary, masked) and the
/// numbered candidates.
pub fn pick_block(mention: &Mention, summary: &str, found: &[Candidate]) -> String {
    let clean = |text: &str| crate::llm::escape_tags(&crate::normalize::mask_personal(text));
    let mut block = format!(
        "<mention>\nplace: {}\nrole: {}\ndistrict: {}\nitem: {}\n</mention>\n<candidates>\n",
        clean(&mention.place),
        clean(&mention.role),
        if mention.district.trim().is_empty() {
            "-".to_string()
        } else {
            clean(&mention.district)
        },
        clean(summary)
    );
    for (i, c) in found.iter().enumerate() {
        block.push_str(&format!(
            "{}. {} | {} | {}\n",
            i + 1,
            clean(&c.name),
            clean(&c.address),
            c.types.join(", ")
        ));
    }
    block.push_str("</candidates>");
    block
}

/// The alias key of a mention: its folded place text and district, spaces collapsed.
pub fn alias_key(mention: &Mention) -> String {
    use crate::places::squash;
    format!("{}|{}", squash(&mention.place), squash(&mention.district))
}

/// What became of one mention.
#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    Place(String, String),
    NotInCity(String),
    Unresolved(String),
    /// A person must pick: why, the question, the LLM's suggestion.
    Ask(&'static str, serde_json::Value, Option<serde_json::Value>),
}

pub struct Resolve {
    settings: PlacesSettings,
    places: PlacesClient,
    llm: LlmConfig,
    claude: crate::llm::ClaudeClient,
    paused_until: Mutex<Option<DateTime<Utc>>>,
    version: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveSetupError {
    #[error(transparent)]
    Settings(#[from] crate::places::PlacesConfigError),
    #[error(transparent)]
    Places(#[from] PlacesError),
    #[error("cannot set up the HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

/// One mention being resolved, with what every step needs.
struct Mentioned<'a> {
    item: &'a Item,
    mention: &'a Mention,
    /// [`alias_key`]: the alias rule's key and the examples' signature.
    key: String,
    /// The item's summary (for the pick question).
    summary: &'a str,
}

/// The id of a mention's alias rule.
fn alias_id(key: &str) -> String {
    format!("alias:{key}")
}

/// What a decided pick resolves to: the outcome, and the same as stored output
/// (`{"place_id": ..}`, `{"not_in_city": true}` or `{"none": true}`).
struct Resolved {
    outcome: Outcome,
    output: serde_json::Value,
}

/// A stored output read back as an outcome.
fn outcome_of(output: &serde_json::Value, by: String) -> Outcome {
    if let Some(place_id) = output["place_id"].as_str() {
        Outcome::Place(place_id.to_string(), by)
    } else if output["not_in_city"] == true {
        Outcome::NotInCity(by)
    } else {
        Outcome::Unresolved(by)
    }
}

/// The candidates a question showed (its `input.candidates`).
fn shown(question: &serde_json::Value) -> Result<Vec<Candidate>, StageError> {
    serde_json::from_value(question["candidates"].clone())
        .map_err(|e| StageError::new(format!("the question's candidates are unreadable: {e}")))
}

impl Resolve {
    pub fn load(
        places_yaml: &std::path::Path,
        llm_yaml: &std::path::Path,
    ) -> Result<Resolve, ResolveSetupError> {
        let settings = PlacesSettings::from_file(places_yaml)?;
        let places = PlacesClient::from_env(&settings)?;
        let version = format!("{RESOLVE_VERSION}+{}", settings.hash);
        Ok(Resolve {
            settings,
            places,
            llm: LlmConfig::new(llm_yaml),
            claude: crate::llm::ClaudeClient::new()?,
            paused_until: Mutex::new(None),
            version,
        })
    }

    async fn resolve(&self, conn: &mut PgConnection, m: &Mentioned<'_>) -> Result<Outcome, StageError> {
        if m.mention.role == "reference" {
            return Ok(Outcome::Unresolved("reference".into()));
        }
        // 1. An active alias: a person's pick for this wording (or a hand-loaded one).
        let alias: Option<serde_json::Value> = sqlx::query_scalar(
            "UPDATE pipeline.rules SET applied = applied + 1
              WHERE id = $1 AND task = 'pick_candidate' AND kind = 'alias' AND state = 'active'
              RETURNING output",
        )
        .bind(alias_id(&m.key))
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(output) = alias {
            return Ok(outcome_of(&output, alias_id(&m.key)));
        }
        // 2. A person's answer to this item's question, against the candidates it showed
        //    (whatever Places says now, and whether or not Places is on).
        let answered: Option<(serde_json::Value, serde_json::Value, String)> = sqlx::query_as(
            "SELECT input, answer, answered_by FROM pipeline.review_queue
              WHERE task = 'pick_candidate' AND raw_item_id = $1 AND signature = $2 AND answered_at IS NOT NULL
              ORDER BY answered_at DESC, id DESC LIMIT 1",
        )
        .bind(m.item.raw_item_id)
        .bind(&m.key)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some((question, answer, by)) = answered {
            let candidates = shown(&question)?;
            let pick = Pick::from_answer(&answer, candidates.len())
                .map_err(|e| StageError::new(format!("stored pick: {e}")))?;
            let resolved = self.decide(conn, m, &candidates, &pick, &by).await?;
            // A person's pick acts alone from now on: the alias.
            sqlx::query(
                "INSERT INTO pipeline.rules (id, task, kind, scope_kind, match, output, confidence, state, provenance,
                     version, created_at, updated_at, approved_at)
                 VALUES ($1, 'pick_candidate', 'alias', 'global', $2, $3, 1, 'active', $4, 1, $5, $5, $5)
                 ON CONFLICT (id) DO UPDATE SET match = EXCLUDED.match, output = EXCLUDED.output,
                     confidence = EXCLUDED.confidence, state = 'active', provenance = EXCLUDED.provenance,
                     version = pipeline.rules.version + 1, updated_at = EXCLUDED.updated_at,
                     approved_at = EXCLUDED.approved_at, retired_at = NULL",
            )
            .bind(alias_id(&m.key))
            .bind(serde_json::json!({"place": m.mention.place, "district": m.mention.district}))
            .bind(&resolved.output)
            .bind(serde_json::json!({"author": by, "raw_item_id": m.item.raw_item_id}))
            .bind(m.item.now)
            .execute(&mut *conn)
            .await?;
            return Ok(resolved.outcome);
        }
        // 3. The LLM's earlier pick for the same wording (an alias example): no call again.
        //    It doesn't become a rule by itself: rules a person hasn't seen don't act alone.
        let example: Option<(serde_json::Value, String)> = sqlx::query_as(
            "SELECT output, decided_by FROM pipeline.examples
              WHERE task = 'pick_candidate' AND signature = $1 AND decided_by LIKE 'llm:%'
              ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(&m.key)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some((output, by)) = example {
            return Ok(outcome_of(&output, by));
        }
        if self.places.is_off() {
            return Ok(Outcome::Unresolved("places_off".into()));
        }
        // 4. Places.
        let query = self.settings.query(&m.mention.place, &m.mention.district);
        let found =
            match crate::places::lookup(&m.item.pool, &self.places, &self.settings, &query, m.item.now).await
            {
                Ok(found) => found,
                Err(PlacesError::Rejected(e)) => return Err(StageError::new(format!("Places: {e}"))),
                Err(err) => {
                    tracing::error!(%err, query, "Places lookup failed; the item is tried again later");
                    return Err(StageError::transient(format!("Places: {err}")));
                }
            };
        // Nothing in the city by that name: unknown to Places, misspelt, or elsewhere. Not a
        // pin, and not "not in the city" either (a lane Places doesn't know is still here).
        if found.is_empty() {
            return Ok(Outcome::Unresolved("places:none".into()));
        }
        if let Matched::One(candidate) = crate::places::match_candidates(
            &m.mention.place,
            m.mention.role == "area",
            &found,
            self.settings.same_place_within_m,
        ) {
            let place_id = self.save_place(conn, m, &candidate).await?;
            return Ok(Outcome::Place(place_id, "places:auto".into()));
        }
        // 5. Someone picks.
        let question = serde_json::json!({
            "place": m.mention.place,
            "role": m.mention.role,
            "district": m.mention.district,
            "item": m.summary,
            "candidates": found,
        });
        self.pick(conn, m, &found, question).await
    }

    /// `pick_candidate` by the LLM, else a person.
    async fn pick(
        &self,
        conn: &mut PgConnection,
        m: &Mentioned<'_>,
        found: &[Candidate],
        question: serde_json::Value,
    ) -> Result<Outcome, StageError> {
        let Some(state) = self.llm.get(m.item.now) else {
            return Ok(Outcome::Ask("no_rule", question, None));
        };
        let settings = match state.as_ref() {
            LlmState::On(settings) => settings,
            LlmState::Off(_) => return Ok(Outcome::Ask("no_llm", question, None)),
        };
        let (Some((task, prompt)), Some(version)) = (&settings.pick_candidate, settings.pick_version())
        else {
            return Ok(Outcome::Ask("no_llm", question, None));
        };
        {
            let paused = self
                .paused_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(until) = *paused
                && m.item.now < until
            {
                return Err(StageError::transient(format!(
                    "Claude API: paused after an outage until {until}"
                )));
            }
        }
        if crate::llm::spent_today(&m.item.pool, m.item.now).await? >= settings.daily_spend_cap_usd {
            return Ok(Outcome::Ask("budget", question, None));
        }
        let user = pick_block(m.mention, m.summary, found);
        let ask = crate::llm::Question {
            record_task: TASK,
            raw_item_id: Some(m.item.raw_item_id),
            task,
            prompt,
            prompt_version: &version,
            schema: pick_schema(),
            user: &user,
            now: m.item.now,
        };
        let offered = found.len();
        let asked = crate::llm::ask(&m.item.pool, &self.claude, settings, &ask, |body| {
            parse_pick(body, offered)
        })
        .await?;
        match asked {
            Asked::Sure {
                answer,
                confidence,
                by,
            } => {
                let resolved = self.decide(conn, m, found, &answer, &by).await?;
                // Kept as the alias example the same wording reuses (with what it resolved to,
                // so reuse needs no candidates).
                let mut output =
                    serde_json::to_value(&answer).map_err(|e| StageError::new(format!("pick: {e}")))?;
                if let (Some(object), Some(resolved)) = (output.as_object_mut(), resolved.output.as_object())
                {
                    object.extend(resolved.clone());
                }
                sqlx::query(
                    "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by, confidence, created_at)
                     VALUES ('pick_candidate', $1, $2, $3, $4, $5, $6)",
                )
                .bind(m.item.raw_item_id)
                .bind(&m.key)
                .bind(output)
                .bind(&by)
                .bind(confidence)
                .bind(m.item.now)
                .execute(&mut *conn)
                .await?;
                Ok(resolved.outcome)
            }
            Asked::Unsure { answer, confidence } => {
                let mut suggestion =
                    serde_json::to_value(&answer).map_err(|e| StageError::new(format!("suggestion: {e}")))?;
                suggestion["confidence"] = serde_json::json!(confidence);
                Ok(Outcome::Ask("unsure", question, Some(suggestion)))
            }
            Asked::Refused => Ok(Outcome::Ask("refused", question, None)),
            Asked::Invalid(_) => Ok(Outcome::Ask("invalid", question, None)),
            Asked::Failed(crate::llm::CallError::Transient(err)) => {
                let until = m.item.now + LLM_PAUSE;
                *self
                    .paused_until
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(until);
                tracing::warn!(error = %err, %until, "Claude API not answering; pick_candidate calls paused");
                Err(StageError::transient(format!("Claude API: {err}")))
            }
            Asked::Failed(err) => {
                tracing::error!(%err, "Claude API call failed; the pick goes to a person");
                let reason = match err {
                    crate::llm::CallError::Unavailable(_) => "llm_unavailable",
                    _ => "llm_error",
                };
                Ok(Outcome::Ask(reason, question, None))
            }
        }
    }

    /// What a pick among `candidates` resolves to (the chosen place saved).
    async fn decide(
        &self,
        conn: &mut PgConnection,
        m: &Mentioned<'_>,
        candidates: &[Candidate],
        pick: &Pick,
        by: &str,
    ) -> Result<Resolved, StageError> {
        Ok(match pick.choice(candidates.len()).map_err(StageError::new)? {
            Choice::Candidate(i) => {
                let place_id = self.save_place(conn, m, &candidates[i]).await?;
                Resolved {
                    output: serde_json::json!({"place_id": place_id}),
                    outcome: Outcome::Place(place_id, by.to_string()),
                }
            }
            Choice::NotInCity => Resolved {
                outcome: Outcome::NotInCity(by.to_string()),
                output: serde_json::json!({"not_in_city": true}),
            },
            Choice::NoneOfThem => Resolved {
                outcome: Outcome::Unresolved(by.to_string()),
                output: serde_json::json!({"none": true}),
            },
        })
    }

    /// Saves (or refreshes) a candidate as a place. An area (a ward, commune or district:
    /// a circle) when the candidate is one or the mention names one, keyed by the unit's
    /// name ("Bình Khánh"); else a point keyed by its Places id. Since the 2025 reform the
    /// city's units are wards and communes: the ward radius unless the mention says
    /// district.
    async fn save_place(
        &self,
        conn: &mut PgConnection,
        m: &Mentioned<'_>,
        candidate: &Candidate,
    ) -> Result<String, StageError> {
        let candidate_is_area = candidate
            .types
            .iter()
            .any(|t| crate::places::AREA_TYPES.contains(&t.as_str()));
        let (id, kind, radius) = if candidate_is_area || m.mention.role == "area" {
            let mention = crate::places::squash(&m.mention.place);
            let name = if candidate_is_area {
                crate::places::squash(&candidate.name)
            } else {
                crate::places::unit_name(&mention).to_string()
            };
            let district = ["quan ", "huyen ", "thanh pho ", "thi xa "]
                .iter()
                .any(|w| mention.starts_with(w));
            let radius = if district {
                self.settings.area_radius_m.district
            } else {
                self.settings.area_radius_m.ward
            };
            (
                format!("area:{}", crate::places::unit_name(&name)),
                "area",
                Some(radius),
            )
        } else {
            (format!("places:{}", candidate.id), "point", None)
        };
        sqlx::query(
            "INSERT INTO pipeline.places (id, kind, geom, radius_m, name, address, types, places_id, created_at, updated_at)
             VALUES ($1, $2, ST_SetSRID(ST_MakePoint($3, $4), 4326)::geography, $5, $6, $7, $8, $9, $10, $10)
             ON CONFLICT (id) DO UPDATE SET geom = EXCLUDED.geom, radius_m = EXCLUDED.radius_m, name = EXCLUDED.name,
                 address = EXCLUDED.address, types = EXCLUDED.types, places_id = EXCLUDED.places_id,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(&id)
        .bind(kind)
        .bind(candidate.longitude)
        .bind(candidate.latitude)
        .bind(radius)
        .bind(&candidate.name)
        .bind(&candidate.address)
        .bind(&candidate.types)
        .bind(&candidate.id)
        .bind(m.item.now)
        .execute(&mut *conn)
        .await?;
        Ok(id)
    }
}

#[async_trait]
impl Stage for Resolve {
    fn name(&self) -> &str {
        "resolve"
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn input(&self) -> State {
        State::Understood
    }

    fn outputs(&self) -> &[State] {
        &[State::Resolved, State::InReview]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        let row: Option<(serde_json::Value, String)> =
            sqlx::query_as("SELECT mentions, summary FROM pipeline.understandings WHERE raw_item_id = $1")
                .bind(item.raw_item_id)
                .fetch_optional(&mut *conn)
                .await?;
        let Some((mentions, summary)) = row else {
            return Err(StageError::new("no understanding: replay from understand"));
        };
        let mentions: Vec<Mention> = serde_json::from_value(mentions)
            .map_err(|e| StageError::new(format!("stored mentions are unreadable: {e}")))?;
        // A replay: the item's mentions are resolved again.
        sqlx::query("DELETE FROM pipeline.mentions WHERE raw_item_id = $1")
            .bind(item.raw_item_id)
            .execute(&mut *conn)
            .await?;
        for (ordinal, mention) in mentions.iter().enumerate() {
            let m = Mentioned {
                item,
                mention,
                key: alias_key(mention),
                summary: &summary,
            };
            let (outcome, place_id, by) = match self.resolve(conn, &m).await? {
                Outcome::Place(id, by) => ("place", Some(id), by),
                Outcome::NotInCity(by) => ("not_in_city", None, by),
                Outcome::Unresolved(by) => ("unresolved", None, by),
                Outcome::Ask(reason, question, suggestion) => {
                    // One question per item at a time: this mention's; the answer brings the
                    // item back, and the next undecided mention (if any) is asked then.
                    let ask = crate::review::Ask {
                        task: TASK,
                        raw_item_id: item.raw_item_id,
                        signature: &m.key,
                        input: &question,
                        reason,
                        suggestion: suggestion.as_ref(),
                    };
                    crate::review::ask(conn, ask, item.now).await?;
                    return Ok(Done::new(State::InReview, self.version.as_str()));
                }
            };
            sqlx::query(
                "INSERT INTO pipeline.mentions (raw_item_id, ordinal, place_text, role, district, outcome, place_id,
                     decided_by, stage_version, resolved_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(item.raw_item_id)
            .bind(i32::try_from(ordinal).unwrap_or(i32::MAX))
            .bind(&mention.place)
            .bind(&mention.role)
            .bind(&mention.district)
            .bind(outcome)
            .bind(place_id)
            .bind(by)
            .bind(&self.version)
            .bind(item.now)
            .execute(&mut *conn)
            .await?;
        }
        crate::review::withdraw(conn, TASK, item.raw_item_id, item.now).await?;
        Ok(Done::new(State::Resolved, self.version.as_str()))
    }
}
