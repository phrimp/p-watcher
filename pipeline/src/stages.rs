//! The walking skeleton's stages: each moves an item on unchanged. Slices 2.2–2.11 replace
//! them one by one with the real stages.

use std::sync::Arc;

use async_trait::async_trait;
use sqlx::PgConnection;

use crate::stage::{Done, Item, Stage, StageError};
use crate::state::State;

pub const STUB_VERSION: &str = "stub-1";

/// A stage that writes nothing and moves every item to its one output state.
pub struct PassThrough {
    name: &'static str,
    input: State,
    output: [State; 1],
}

impl PassThrough {
    pub fn new(name: &'static str, input: State, output: State) -> PassThrough {
        PassThrough {
            name,
            input,
            output: [output],
        }
    }
}

#[async_trait]
impl Stage for PassThrough {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        STUB_VERSION.to_string()
    }

    fn input(&self) -> State {
        self.input
    }

    fn outputs(&self) -> &[State] {
        &self.output
    }

    async fn process(&self, _conn: &mut PgConnection, _item: &Item) -> Result<Done, StageError> {
        Ok(Done::new(self.output[0], STUB_VERSION))
    }
}

/// The stage list in pipeline order, all stubs.
pub fn skeleton() -> Vec<PassThrough> {
    vec![
        PassThrough::new("normalize", State::New, State::Normalized),
        PassThrough::new("gate", State::Normalized, State::Accepted),
        PassThrough::new("dedupe", State::Accepted, State::Canonical),
        PassThrough::new("understand", State::Canonical, State::Understood),
        PassThrough::new("resolve", State::Understood, State::Resolved),
        PassThrough::new("assemble", State::Resolved, State::Assembled),
        PassThrough::new("publish", State::Assembled, State::Published),
    ]
}

/// The normalize stage (slice 2.2): reads the inbox row, writes `pipeline.normalized_items`
/// (replacing any earlier output), and moves the item to `normalized`.
pub struct Normalize {
    normalizer: crate::normalize::Normalizer,
}

impl Normalize {
    pub fn new(normalizer: crate::normalize::Normalizer) -> Normalize {
        Normalize { normalizer }
    }
}

#[async_trait]
impl Stage for Normalize {
    fn name(&self) -> &str {
        "normalize"
    }

    fn version(&self) -> String {
        self.normalizer.version().to_string()
    }

    fn input(&self) -> State {
        State::New
    }

    fn outputs(&self) -> &[State] {
        &[State::Normalized]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        type Row = (
            Option<String>,
            Option<String>,
            Option<chrono::DateTime<chrono::Utc>>,
            chrono::DateTime<chrono::Utc>,
        );
        let (title, text, published_at, fetched_at): Row = sqlx::query_as(
            "SELECT title, text, published_at, fetched_at FROM ingest.raw_items WHERE id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_one(&mut *conn)
        .await?;
        let out = self.normalizer.normalize(&crate::normalize::Input {
            title: title.as_deref(),
            text: text.as_deref(),
            published_at,
            fetched_at,
        });
        let admin_names = serde_json::to_value(&out.admin_names)
            .map_err(|err| StageError::new(format!("cannot encode the administrative names: {err}")))?;
        sqlx::query(
            "INSERT INTO pipeline.normalized_items (raw_item_id, display_text, expanded_text, folded_text,
                 hashtags, emojis, admin_names, flags, stage_version, normalized_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (raw_item_id) DO UPDATE SET
                 display_text = EXCLUDED.display_text, expanded_text = EXCLUDED.expanded_text,
                 folded_text = EXCLUDED.folded_text, hashtags = EXCLUDED.hashtags,
                 emojis = EXCLUDED.emojis, admin_names = EXCLUDED.admin_names, flags = EXCLUDED.flags,
                 stage_version = EXCLUDED.stage_version, normalized_at = EXCLUDED.normalized_at",
        )
        .bind(item.raw_item_id)
        .bind(&out.display_text)
        .bind(&out.expanded_text)
        .bind(&out.folded_text)
        .bind(&out.hashtags)
        .bind(&out.emojis)
        .bind(admin_names)
        .bind(out.flag_names())
        .bind(self.normalizer.version())
        .bind(item.now)
        .execute(&mut *conn)
        .await?;
        Ok(Done::new(State::Normalized, self.normalizer.version()))
    }
}

type RulesFile = crate::reload::Reloading<crate::quality::Gate, crate::quality::ConfigError>;
type ScopesFile = crate::reload::Reloading<crate::sources::Scopes, crate::sources::SourcesError>;

/// The quality gate stage (slice 2.3): reads the normalized item and its source's scope,
/// writes `pipeline.quality_verdicts` (replacing any earlier verdict), and moves the item
/// to `accepted` or `quarantined`. `quality.yaml` and `sources.yaml` reload while running.
pub struct Gate {
    rules: RulesFile,
    scopes: ScopesFile,
}

#[derive(Debug, thiserror::Error)]
pub enum GateSetupError {
    #[error(transparent)]
    Rules(#[from] crate::reload::LoadError<crate::quality::ConfigError>),
    #[error(transparent)]
    Sources(#[from] crate::reload::LoadError<crate::sources::SourcesError>),
}

impl Gate {
    pub fn load(
        quality_yaml: &std::path::Path,
        sources_yaml: &std::path::Path,
    ) -> Result<Gate, GateSetupError> {
        Ok(Gate {
            rules: RulesFile::load(quality_yaml, crate::quality::Gate::from_bytes)?,
            scopes: ScopesFile::load(sources_yaml, crate::sources::Scopes::from_bytes)?,
        })
    }
}

#[async_trait]
impl Stage for Gate {
    fn name(&self) -> &str {
        "gate"
    }

    fn version(&self) -> String {
        self.rules.current().version().to_string()
    }

    fn input(&self) -> State {
        State::Normalized
    }

    fn outputs(&self) -> &[State] {
        &[State::Accepted, State::Quarantined]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        let rules = self.rules.get(item.now);
        let scopes = self.scopes.get(item.now);
        type Row = (String, String, Vec<String>, bool);
        let row: Option<Row> = sqlx::query_as(
            "SELECT r.source_id, n.folded_text, n.flags, n.admin_names <> '[]'::jsonb
               FROM pipeline.normalized_items n JOIN ingest.raw_items r ON r.id = n.raw_item_id
              WHERE n.raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((source_id, folded_text, flags, names_city_units)) = row else {
            return Err(StageError::new("no normalized item: replay from normalize"));
        };
        let verdict = rules.assess(&crate::quality::GateInput {
            folded_text: &folded_text,
            flags: &flags,
            names_city_units,
            scope: scopes.of(&source_id),
        });
        sqlx::query(
            "INSERT INTO pipeline.quality_verdicts (raw_item_id, accepted, score, reasons, ad_signals, spam,
                 stage_version, assessed_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (raw_item_id) DO UPDATE SET
                 accepted = EXCLUDED.accepted, score = EXCLUDED.score, reasons = EXCLUDED.reasons,
                 ad_signals = EXCLUDED.ad_signals, spam = EXCLUDED.spam,
                 stage_version = EXCLUDED.stage_version, assessed_at = EXCLUDED.assessed_at",
        )
        .bind(item.raw_item_id)
        .bind(verdict.accepted)
        .bind(verdict.score.map(|s| s as f32))
        .bind(verdict.reason_names())
        .bind(&verdict.ad_signals)
        .bind(&verdict.spam)
        .bind(rules.version())
        .bind(item.now)
        .execute(&mut *conn)
        .await?;
        let to = if verdict.accepted {
            State::Accepted
        } else {
            State::Quarantined
        };
        Ok(Done::new(to, rules.version()))
    }
}

/// The duplicate detector stage (slice 2.4): fingerprints the accepted item and looks for
/// an original it copies: a canonical item at least `threshold` alike, first seen earlier
/// within the window, still canonical (not quarantined or sent back by a replay), the
/// newest version of its post, and another post than this one. Found: the item becomes a
/// `duplicate` linked to the most alike (on a tie, the earliest) original, and copies that
/// were linked to the item itself move to that original, so no copy points at a copy.
/// Else it is `canonical`. An original processed after its copy (ingest committed out of
/// order, or a retry) never becomes that copy's duplicate: both stay canonical, and the
/// story assembler groups them. Items are deduplicated one at a time (a
/// transaction-level advisory lock). A replay redoes an item's fingerprint and link.
pub struct Dedupe {
    deduper: crate::dedupe::Deduper,
}

/// The advisory lock key that serializes the dedupe stage ("dedupe" in ASCII).
const DEDUPE_LOCK: i64 = 0x6465_6475_7065;

impl Dedupe {
    pub fn new(deduper: crate::dedupe::Deduper) -> Dedupe {
        Dedupe { deduper }
    }
}

#[async_trait]
impl Stage for Dedupe {
    fn name(&self) -> &str {
        "dedupe"
    }

    fn version(&self) -> String {
        self.deduper.version().to_string()
    }

    fn input(&self) -> State {
        State::Accepted
    }

    fn outputs(&self) -> &[State] {
        &[State::Canonical, State::Duplicate]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        let version = self.deduper.version();
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(DEDUPE_LOCK)
            .execute(&mut *conn)
            .await?;
        type Row = (String, String, String, chrono::DateTime<chrono::Utc>);
        let row: Option<Row> = sqlx::query_as(
            "SELECT n.folded_text, r.source_id, r.external_id, r.first_seen_at
               FROM pipeline.normalized_items n JOIN ingest.raw_items r ON r.id = n.raw_item_id
              WHERE n.raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((folded_text, source_id, external_id, first_seen_at)) = row else {
            return Err(StageError::new("no normalized item: replay from normalize"));
        };
        // A replay: what this stage decided for the item before is decided again.
        sqlx::query("DELETE FROM pipeline.duplicate_links WHERE raw_item_id = $1")
            .bind(item.raw_item_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM pipeline.dedupe_fingerprints WHERE raw_item_id = $1")
            .bind(item.raw_item_id)
            .execute(&mut *conn)
            .await?;

        let fingerprint = self.deduper.fingerprint(&folded_text);
        // Band hashes for lookup and storage; none for a text too short to judge.
        let bands: Option<(Vec<i16>, Vec<i64>)> =
            (!self.deduper.too_short(&fingerprint)).then(|| fingerprint.bands().into_iter().unzip());
        let best = match &bands {
            None => None,
            Some((band_numbers, hashes)) => {
                // From the band index to the candidates, then the checks on each.
                let candidates: Vec<(i64, Vec<i64>, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
                    "WITH hits AS (
                         SELECT DISTINCT b.raw_item_id
                           FROM unnest($6::smallint[], $7::bigint[]) AS u (band, hash)
                           JOIN pipeline.dedupe_bands b USING (band, hash))
                     SELECT f.raw_item_id, f.shingles, f.first_seen_at
                       FROM hits
                       JOIN pipeline.dedupe_fingerprints f USING (raw_item_id)
                       JOIN pipeline.item_states s USING (raw_item_id)
                       JOIN ingest.raw_items r ON r.id = f.raw_item_id
                      WHERE f.canonical
                        AND s.state IN ('canonical', 'in_review', 'understood', 'resolved', 'assembled', 'published')
                        AND f.first_seen_at >= $2 - make_interval(hours => $3)
                        AND (f.first_seen_at < $2 OR (f.first_seen_at = $2 AND f.raw_item_id < $1))
                        AND NOT (f.source_id = $4 AND f.external_id = $5)
                        AND NOT EXISTS (SELECT 1 FROM ingest.raw_items newer
                                         WHERE newer.source_id = r.source_id
                                           AND newer.external_id = r.external_id
                                           AND newer.version > r.version)",
                )
                .bind(item.raw_item_id)
                .bind(first_seen_at)
                .bind(self.deduper.window_hours)
                .bind(&source_id)
                .bind(&external_id)
                .bind(band_numbers)
                .bind(hashes)
                .fetch_all(&mut *conn)
                .await?;
                candidates
                    .into_iter()
                    .map(|(id, shingles, seen)| {
                        (
                            fingerprint.similarity(&crate::dedupe::Fingerprint::from_stored(&shingles)),
                            seen,
                            id,
                        )
                    })
                    .filter(|(similarity, _, _)| *similarity >= self.deduper.threshold)
                    // Most alike first; on a tie, the earliest seen.
                    .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)))
            }
        };

        sqlx::query(
            "INSERT INTO pipeline.dedupe_fingerprints (raw_item_id, canonical, shingles, source_id, external_id,
                 first_seen_at, stage_version)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(item.raw_item_id)
        .bind(best.is_none())
        .bind(fingerprint.stored())
        .bind(&source_id)
        .bind(&external_id)
        .bind(first_seen_at)
        .bind(version)
        .execute(&mut *conn)
        .await?;

        match (best, bands) {
            (Some((similarity, _, canonical)), _) => {
                sqlx::query(
                    "INSERT INTO pipeline.duplicate_links (raw_item_id, canonical_raw_item_id, similarity,
                         stage_version, linked_at)
                     VALUES ($1, $2, $3, $4, $5)",
                )
                .bind(item.raw_item_id)
                .bind(canonical)
                .bind(similarity as f32)
                .bind(version)
                .bind(item.now)
                .execute(&mut *conn)
                .await?;
                // Copies of this item (from before a replay made it a copy) follow it to
                // its original.
                sqlx::query(
                    "UPDATE pipeline.duplicate_links SET canonical_raw_item_id = $2
                      WHERE canonical_raw_item_id = $1",
                )
                .bind(item.raw_item_id)
                .bind(canonical)
                .execute(&mut *conn)
                .await?;
                Ok(Done::new(State::Duplicate, version))
            }
            (None, bands) => {
                if let Some((band_numbers, hashes)) = bands {
                    sqlx::query(
                        "INSERT INTO pipeline.dedupe_bands (raw_item_id, band, hash)
                         SELECT $1, band, hash FROM unnest($2::smallint[], $3::bigint[]) AS t (band, hash)",
                    )
                    .bind(item.raw_item_id)
                    .bind(&band_numbers)
                    .bind(&hashes)
                    .execute(&mut *conn)
                    .await?;
                }
                Ok(Done::new(State::Canonical, version))
            }
        }
    }
}

/// The understand stage (slice 2.5): the decision engine for `understand`.
/// 1. A person already answered for this item (an example, kept across replays): use it.
/// 2. An active rule decides it: use the rule's answer (counted on the rule).
/// 3. Otherwise the fallback chain: (the LLM, from slice 2.6, then) a person: the item is
///    asked about in the review queue and waits in `in_review`; the answer sends it back.
pub struct Understand {
    settings: crate::engine::EngineSettings,
    threshold: f64,
    sources: ScopesFile,
    rules: std::sync::Mutex<Option<(RulesToken, Arc<crate::engine::RuleSet>)>>,
    version: String,
}

type RulesToken = crate::rule_store::Token;

pub const UNDERSTAND_VERSION: &str = "understand-1";

#[derive(Debug, thiserror::Error)]
pub enum UnderstandSetupError {
    #[error(transparent)]
    Settings(#[from] crate::engine::SettingsError),
    #[error("{0}: no threshold for the understand task")]
    NoThreshold(String),
    #[error(transparent)]
    Sources(#[from] crate::reload::LoadError<crate::sources::SourcesError>),
}

impl Understand {
    pub fn load(
        engine_yaml: &std::path::Path,
        sources_yaml: &std::path::Path,
    ) -> Result<Understand, UnderstandSetupError> {
        let settings = crate::engine::EngineSettings::from_file(engine_yaml)?;
        let threshold = settings
            .threshold("understand")
            .ok_or_else(|| UnderstandSetupError::NoThreshold(engine_yaml.display().to_string()))?;
        Ok(Understand {
            settings,
            threshold,
            sources: ScopesFile::load(sources_yaml, crate::sources::Scopes::from_bytes)?,
            rules: std::sync::Mutex::new(None),
            version: UNDERSTAND_VERSION.to_string(),
        })
    }

    /// The active understand rules, compiled again only when they changed.
    async fn rules(&self, conn: &mut PgConnection) -> Result<Arc<crate::engine::RuleSet>, StageError> {
        let token = crate::rule_store::token(conn, "understand").await?;
        {
            // Plain data, left whole by every write: a panic elsewhere can't half-update it.
            let cached = self
                .rules
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((seen, rules)) = cached.as_ref()
                && *seen == token
            {
                return Ok(rules.clone());
            }
        }
        let (rules, unreadable) = crate::rule_store::active_in(conn, "understand").await?;
        let (set, invalid) = crate::engine::RuleSet::lenient(rules, self.threshold);
        // A bad stored rule is left out, not allowed to stop every item.
        for err in &unreadable {
            tracing::error!(%err, "understand rule left out");
        }
        for err in &invalid {
            tracing::error!(%err, "understand rule left out");
        }
        let set = Arc::new(set);
        let mut cached = self
            .rules
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *cached = Some((token, set.clone()));
        Ok(set)
    }
}

#[async_trait]
impl Stage for Understand {
    fn name(&self) -> &str {
        "understand"
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn input(&self) -> State {
        State::Canonical
    }

    fn outputs(&self) -> &[State] {
        &[State::Understood, State::InReview]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        type Row = (
            String,
            Option<String>,
            String,
            String,
            String,
            String,
            serde_json::Value,
            Vec<String>,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT r.source_id, r.title, r.url, n.display_text, n.expanded_text, n.folded_text, n.admin_names, n.flags
               FROM pipeline.normalized_items n JOIN ingest.raw_items r ON r.id = n.raw_item_id
              WHERE n.raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((source_id, title, url, display_text, expanded_text, folded_text, admin_json, flags)) = row
        else {
            return Err(StageError::new("no normalized item: replay from normalize"));
        };
        let admin_names: Vec<crate::admin::AdminName> = serde_json::from_value(admin_json)
            .map_err(|e| StageError::new(format!("stored administrative names are unreadable: {e}")))?;
        let signature = crate::engine::signature(&self.settings, &source_id, &folded_text, &admin_names);
        let sources = self.sources.get(item.now);

        // 1. A person's answer, from before a replay or just given.
        let answered: Option<(serde_json::Value, String)> = sqlx::query_as(
            "SELECT output, decided_by FROM pipeline.examples
              WHERE task = 'understand' AND raw_item_id = $1 AND decided_by LIKE 'human:%'
              ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let decided = match answered {
            Some((output, decided_by)) => {
                let output = crate::understanding::Understanding::from_answer(&output)
                    .map_err(|e| StageError::new(format!("stored answer: {e}")))?;
                Some((output, decided_by, 1.0))
            }
            None => {
                // 2. The rules.
                let rules = self.rules(conn).await?;
                let input = crate::engine::UnderstandInput {
                    source_id: &source_id,
                    platform: sources.platform(&source_id),
                    folded_text: &folded_text,
                    expanded_text: &expanded_text,
                    has_admin_names: !admin_names.is_empty(),
                };
                match rules.decide(&input) {
                    Some(decision) => {
                        sqlx::query("UPDATE pipeline.rules SET applied = applied + 1 WHERE id = $1")
                            .bind(&decision.rule_id)
                            .execute(&mut *conn)
                            .await?;
                        let by = format!("rule:{}@{}", decision.rule_id, decision.rule_version);
                        Some((decision.output, by, decision.confidence))
                    }
                    None => None,
                }
            }
        };

        let Some((output, decided_by, confidence)) = decided else {
            // 3. The fallback chain: a person (the LLM joins in slice 2.6).
            let question = serde_json::json!({
                "source_id": source_id,
                "url": url,
                "title": title,
                "text": display_text,
                "expanded_text": expanded_text,
                "admin_names": admin_names.iter().map(|a| a.phrase.clone()).collect::<Vec<_>>(),
                "flags": flags,
            });
            crate::review::ask(
                conn,
                "understand",
                item.raw_item_id,
                &signature,
                &question,
                "no_rule",
                item.now,
            )
            .await?;
            return Ok(Done::new(State::InReview, self.version.as_str()));
        };
        // Decided after all (a rule, after a replay): an open question is moot.
        crate::review::withdraw(conn, "understand", item.raw_item_id, item.now).await?;
        sqlx::query(
            "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
                 decided_by, confidence, signature, stage_version, understood_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (raw_item_id) DO UPDATE SET
                 category = EXCLUDED.category, summary = EXCLUDED.summary, mentions = EXCLUDED.mentions,
                 status = EXCLUDED.status, needs_location = EXCLUDED.needs_location,
                 decided_by = EXCLUDED.decided_by, confidence = EXCLUDED.confidence,
                 signature = EXCLUDED.signature, stage_version = EXCLUDED.stage_version,
                 understood_at = EXCLUDED.understood_at",
        )
        .bind(item.raw_item_id)
        .bind(&output.category)
        .bind(&output.summary)
        .bind(serde_json::to_value(&output.mentions).map_err(|e| StageError::new(format!("mentions: {e}")))?)
        .bind(&output.status)
        .bind(output.needs_location)
        .bind(&decided_by)
        .bind(confidence as f32)
        .bind(&signature)
        .bind(&self.version)
        .bind(item.now)
        .execute(&mut *conn)
        .await?;
        Ok(Done::new(State::Understood, self.version.as_str()))
    }
}
