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
type RegistryFile = crate::reload::Reloading<crate::sources::Registry, crate::sources::SourcesError>;

/// The quality gate stage (slice 2.3): reads the normalized item and its source's scope,
/// writes `pipeline.quality_verdicts` (replacing any earlier verdict), and moves the item
/// to `accepted`, `quarantined` or `flagged`. `quality.yaml`, `sources.yaml` and
/// `categories.yaml` reload while running.
///
/// A flagged item (categories slice K.2) is filed where understandings are: its
/// `flagged/*` category, decided by `gate:<pattern>@<gate version>`, so lineage shows what
/// filed it (with no summary, mentions or place: it is never published). Its contacts,
/// found by regex, replace the item version's rows in the `private` schema (source
/// `gate_regex`). Flagged on a replay, it leaves its story and its publication, it no longer
/// counts as a copy's spread, and its own copies go back to the duplicate detector. A
/// verdict that isn't flagged, for an item an earlier run flagged, removes what that left:
/// the gate's understanding and the item's people rows (a replay from the gate goes
/// through understanding again, which writes its own).
pub struct Gate {
    rules: RulesFile,
    registry: RegistryFile,
    categories: crate::categories::CategoryFile,
    /// llm.yaml next to quality.yaml: only to warn when ads are let through to a prompt that
    /// can't file them ([`crate::quality::ad_switch_warning`]).
    llm: crate::llm::LlmConfig,
    /// The gate version and llm.yaml state last warned about: a warning once per load or
    /// reload of either file, not per item.
    warned: std::sync::Mutex<Option<String>>,
}

#[derive(Debug, thiserror::Error)]
pub enum GateSetupError {
    #[error(transparent)]
    Rules(#[from] crate::reload::LoadError<crate::quality::ConfigError>),
    #[error(transparent)]
    Sources(#[from] crate::reload::LoadError<crate::sources::SourcesError>),
    #[error(transparent)]
    Categories(#[from] crate::reload::LoadError<crate::categories::CategoriesError>),
}

impl Gate {
    pub fn load(
        quality_yaml: &std::path::Path,
        sources_yaml: &std::path::Path,
        categories_yaml: &std::path::Path,
    ) -> Result<Gate, GateSetupError> {
        Ok(Gate {
            rules: RulesFile::load(quality_yaml, crate::quality::Gate::from_bytes)?,
            registry: RegistryFile::load(sources_yaml, crate::sources::Registry::from_bytes)?,
            categories: crate::categories::CategoryFile::load(categories_yaml)?,
            llm: crate::llm::LlmConfig::new(
                &quality_yaml
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .join("llm.yaml"),
            ),
            warned: std::sync::Mutex::new(None),
        })
    }

    /// Logs [`crate::quality::ad_switch_warning`] when the gate or llm.yaml in force changed
    /// since it was last checked and the pair lets ads through to an older prompt.
    fn warn_ad_switch(&self, rules: &crate::quality::Gate, now: chrono::DateTime<chrono::Utc>) {
        let llm = self.llm.get(now);
        let llm_key = match llm.as_deref() {
            Some(crate::llm::LlmState::On(settings)) => settings.hash.clone(),
            Some(crate::llm::LlmState::Off(why)) => why.clone(),
            None => String::new(),
        };
        let key = format!("{} {llm_key}", rules.version());
        {
            let mut warned = self
                .warned
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if warned.as_deref() == Some(key.as_str()) {
                return;
            }
            *warned = Some(key);
        }
        if let Some(warning) = crate::quality::ad_switch_warning(rules, llm.as_deref()) {
            tracing::warn!(gate = rules.version(), "{warning}");
        }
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
        &[State::Accepted, State::Quarantined, State::Flagged]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        let rules = self.rules.get(item.now);
        self.warn_ad_switch(&rules, item.now);
        let scopes = self.registry.get(item.now);
        type Row = (String, String, String, Vec<String>, bool);
        let row: Option<Row> = sqlx::query_as(
            "SELECT r.source_id, n.display_text, n.folded_text, n.flags, n.admin_names <> '[]'::jsonb
               FROM pipeline.normalized_items n JOIN ingest.raw_items r ON r.id = n.raw_item_id
              WHERE n.raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((source_id, display_text, folded_text, flags, names_city_units)) = row else {
            return Err(StageError::new("no normalized item: replay from normalize"));
        };
        let mut verdict = rules.assess(&crate::quality::GateInput {
            folded_text: &folded_text,
            flags: &flags,
            names_city_units,
            scope: scopes.of(&source_id),
        });
        let categories = match &verdict.category {
            Some(category) => {
                // A category the list no longer has (an edit since quality.yaml loaded) is
                // read as flagged/other, as everywhere else.
                let categories = self.categories.get(conn, item.now).await;
                verdict.category = Some(categories.listed_or_other(category));
                Some(categories)
            }
            None => None,
        };
        // Whether an earlier run flagged it (its leftovers go when it isn't flagged now).
        let was_flagged: Option<Option<String>> =
            sqlx::query_scalar("SELECT category FROM pipeline.quality_verdicts WHERE raw_item_id = $1")
                .bind(item.raw_item_id)
                .fetch_optional(&mut *conn)
                .await?;
        let was_flagged = was_flagged.flatten().is_some();
        sqlx::query(
            "INSERT INTO pipeline.quality_verdicts (raw_item_id, accepted, score, reasons, ad_signals, spam,
                 category, stage_version, assessed_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (raw_item_id) DO UPDATE SET
                 accepted = EXCLUDED.accepted, score = EXCLUDED.score, reasons = EXCLUDED.reasons,
                 ad_signals = EXCLUDED.ad_signals, spam = EXCLUDED.spam, category = EXCLUDED.category,
                 stage_version = EXCLUDED.stage_version, assessed_at = EXCLUDED.assessed_at",
        )
        .bind(item.raw_item_id)
        .bind(verdict.accepted)
        .bind(verdict.score.map(|s| s as f32))
        .bind(verdict.reason_names())
        .bind(&verdict.ad_signals)
        .bind(&verdict.spam)
        .bind(&verdict.category)
        .bind(rules.version())
        .bind(item.now)
        .execute(&mut *conn)
        .await?;
        let Some(category) = &verdict.category else {
            if was_flagged {
                sqlx::query(
                    "DELETE FROM pipeline.understandings WHERE raw_item_id = $1 AND decided_by LIKE 'gate:%'",
                )
                .bind(item.raw_item_id)
                .execute(&mut *conn)
                .await?;
                crate::people::replace(
                    conn,
                    item.raw_item_id,
                    crate::people::Source::GateRegex,
                    &format!("gate:@{}", rules.version()),
                    item.now,
                    &crate::people::Rows::default(),
                )
                .await?;
            }
            let to = if verdict.accepted {
                State::Accepted
            } else {
                State::Quarantined
            };
            // A repost quarantined on a replay no longer keeps its original's story live.
            if !verdict.accepted {
                let original: Option<i64> = sqlx::query_scalar(
                    "SELECT canonical_raw_item_id FROM pipeline.duplicate_links WHERE raw_item_id = $1",
                )
                .bind(item.raw_item_id)
                .fetch_optional(&mut *conn)
                .await?;
                if let Some(original) = original {
                    let categories = self.categories.get(conn, item.now).await;
                    crate::assemble::reposts_changed(conn, &categories, original, item.now).await?;
                }
            }
            return Ok(Done::new(to, rules.version()));
        };
        // Flagged on a replay: what later stages made of it goes. It leaves its story
        // (worked out again from the others, or removed) and its publication, and open
        // questions about it are withdrawn.
        if let Some(categories) = &categories {
            crate::assemble::withdraw_item(conn, categories, item.raw_item_id, item.now).await?;
            let reason = format!("gate: its original {} was flagged", item.raw_item_id);
            crate::assemble::release_duplicates(conn, categories, item.raw_item_id, &reason, item.now)
                .await?;
        }
        for task in ["understand", "pick_candidate", "same_story"] {
            crate::review::withdraw(conn, task, item.raw_item_id, item.now).await?;
        }
        let pattern = verdict.spam_pattern.as_deref().unwrap_or_default();
        let decided_by = format!("gate:{pattern}@{}", rules.version());
        sqlx::query(
            "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
                 decided_by, confidence, signature, stage_version, understood_at, contexts_through)
             VALUES ($1, $2, '', '[]', 'info', false, $3, 1, '', $4, $5, NULL)
             ON CONFLICT (raw_item_id) DO UPDATE SET
                 category = EXCLUDED.category, summary = EXCLUDED.summary, mentions = EXCLUDED.mentions,
                 status = EXCLUDED.status, needs_location = EXCLUDED.needs_location,
                 decided_by = EXCLUDED.decided_by, confidence = EXCLUDED.confidence,
                 signature = EXCLUDED.signature, stage_version = EXCLUDED.stage_version,
                 understood_at = EXCLUDED.understood_at, contexts_through = EXCLUDED.contexts_through,
                 proposed_category = NULL",
        )
        .bind(item.raw_item_id)
        .bind(category)
        .bind(&decided_by)
        .bind(rules.version())
        .bind(item.now)
        .execute(&mut *conn)
        .await?;
        let found = crate::people::gate_contacts(&display_text);
        crate::people::write(
            conn,
            item.raw_item_id,
            crate::people::Source::GateRegex,
            &decided_by,
            item.now,
            &[],
            &found.contacts,
            &found.tokens,
        )
        .await
        .map_err(|err| StageError::new(format!("the gate's contacts: {err}")))?;
        Ok(Done::new(State::Flagged, rules.version()))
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
    /// Lifetimes, for the story of an original whose copies changed.
    categories: crate::categories::CategoryFile,
}

/// The advisory lock key that serializes the dedupe stage ("dedupe" in ASCII).
const DEDUPE_LOCK: i64 = 0x6465_6475_7065;

impl Dedupe {
    pub fn new(deduper: crate::dedupe::Deduper, categories: crate::categories::CategoryFile) -> Dedupe {
        Dedupe { deduper, categories }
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
        &[State::Canonical, State::Duplicate, State::Flagged]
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
        // Flagged by the gate (a replay from here reaches it too): it stays flagged, with no
        // fingerprint or link.
        let gate_flagged: Option<Option<String>> =
            sqlx::query_scalar("SELECT category FROM pipeline.quality_verdicts WHERE raw_item_id = $1")
                .bind(item.raw_item_id)
                .fetch_optional(&mut *conn)
                .await?;
        if gate_flagged.flatten().is_some() {
            return Ok(Done::new(State::Flagged, version));
        }
        // A replay: what this stage decided for the item before is decided again.
        sqlx::query(
            "DELETE FROM pipeline.understandings WHERE raw_item_id = $1 AND decided_by LIKE 'dedupe:%'",
        )
        .bind(item.raw_item_id)
        .execute(&mut *conn)
        .await?;
        // The original it was a copy of: its story may count the copy as a repost.
        let previous: Option<i64> = sqlx::query_scalar(
            "DELETE FROM pipeline.duplicate_links WHERE raw_item_id = $1 RETURNING canonical_raw_item_id",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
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
                let candidates: Vec<(i64, Vec<i64>, chrono::DateTime<chrono::Utc>, String)> = sqlx::query_as(
                    "WITH hits AS (
                         SELECT DISTINCT b.raw_item_id
                           FROM unnest($6::smallint[], $7::bigint[]) AS u (band, hash)
                           JOIN pipeline.dedupe_bands b USING (band, hash))
                     SELECT f.raw_item_id, f.shingles, f.first_seen_at, s.state
                       FROM hits
                       JOIN pipeline.dedupe_fingerprints f USING (raw_item_id)
                       JOIN pipeline.item_states s USING (raw_item_id)
                       JOIN ingest.raw_items r ON r.id = f.raw_item_id
                      WHERE f.canonical
                        AND s.state IN ('canonical', 'in_review', 'understood', 'resolved', 'assembled', 'published',
                                        'flagged')
                        -- flagged by understanding (its copies inherit it), never by the gate: a
                        -- spam pattern judges each text, and an original the gate flags on a
                        -- replay keeps its fingerprint, but its copies become items of their own
                        AND NOT (s.state = 'flagged' AND EXISTS (
                                 SELECT 1 FROM pipeline.quality_verdicts q
                                  WHERE q.raw_item_id = f.raw_item_id AND q.category IS NOT NULL))
                        -- within the window; a listing's or an event's (outside news) runs from
                        -- its latest repost still counted, so a room reposted daily stays one item
                        AND (f.first_seen_at >= $2 - make_interval(hours => $3)
                             OR (EXISTS (SELECT 1 FROM pipeline.understandings u
                                          WHERE u.raw_item_id = f.raw_item_id
                                            AND pipeline.category_group(u.category) <> 'news')
                                 AND EXISTS (SELECT 1 FROM pipeline.duplicate_links d
                                               JOIN pipeline.dedupe_fingerprints c ON c.raw_item_id = d.raw_item_id
                                               JOIN pipeline.item_states cs ON cs.raw_item_id = d.raw_item_id
                                              WHERE d.canonical_raw_item_id = f.raw_item_id
                                                AND cs.state IN ('accepted', 'duplicate')
                                                AND c.first_seen_at >= $2 - make_interval(hours => $3)
                                                AND c.first_seen_at <= $2)))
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
                    .map(|(id, shingles, seen, state)| {
                        (
                            fingerprint.similarity(&crate::dedupe::Fingerprint::from_stored(&shingles)),
                            seen,
                            id,
                            state == "flagged",
                        )
                    })
                    .filter(|(similarity, ..)| *similarity >= self.deduper.threshold)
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

        let (done, original) = match (best, bands) {
            (Some((similarity, _, canonical, flagged)), _) => {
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
                // A copy of an item flagged by understanding (or a person) is flagged too, as
                // its copy: no call to understand the same text again. Filed where
                // understandings are, decided by this stage.
                if flagged {
                    sqlx::query(
                        "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status,
                             needs_location, decided_by, confidence, signature, stage_version, understood_at,
                             contexts_through)
                         SELECT $1, u.category, '', '[]', 'info', false, $3, 1, '', $4, $5, NULL
                           FROM pipeline.understandings u WHERE u.raw_item_id = $2
                         ON CONFLICT (raw_item_id) DO UPDATE SET
                             category = EXCLUDED.category, summary = EXCLUDED.summary, mentions = EXCLUDED.mentions,
                             status = EXCLUDED.status, needs_location = EXCLUDED.needs_location,
                             decided_by = EXCLUDED.decided_by, confidence = EXCLUDED.confidence,
                             signature = EXCLUDED.signature, stage_version = EXCLUDED.stage_version,
                             understood_at = EXCLUDED.understood_at, contexts_through = NULL,
                             proposed_category = NULL",
                    )
                    .bind(item.raw_item_id)
                    .bind(canonical)
                    .bind(format!("dedupe:copy-of:{canonical}@{version}"))
                    .bind(version)
                    .bind(item.now)
                    .execute(&mut *conn)
                    .await?;
                    (Done::new(State::Flagged, version), Some(canonical))
                } else {
                    (Done::new(State::Duplicate, version), Some(canonical))
                }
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
                (Done::new(State::Canonical, version), None)
            }
        };
        // A copy now (a replay found it an original): it leaves the story and publication
        // it had as an original, so a doubled listing or a scam's copy isn't left live.
        // A listing's or an event's story counts its copies as reports (reposts): the
        // original's story is worked out again, and the one it was a copy of before.
        let mut originals: Vec<i64> = [previous, original].into_iter().flatten().collect();
        originals.dedup();
        if originals.is_empty() {
            return Ok(done);
        }
        let categories = self.categories.get(conn, item.now).await;
        if original.is_some() {
            crate::assemble::withdraw_item(conn, &categories, item.raw_item_id, item.now).await?;
        }
        for original in originals {
            crate::assemble::reposts_changed(conn, &categories, original, item.now).await?;
        }
        Ok(done)
    }
}

/// The understand stage (slice 2.5): the decision engine for `understand`.
/// 1. A person already answered for this item (an example, kept across replays): use it.
/// 2. An active rule decides it: use the rule's answer (counted on the rule).
/// 3. Otherwise the fallback chain: the LLM (slice 2.6), then a person: the item is asked
///    about in the review queue and waits in `in_review`; the answer sends it back.
pub struct Understand {
    settings: crate::engine::EngineSettings,
    threshold: f64,
    sources: RegistryFile,
    rules: std::sync::Mutex<Option<(RulesToken, Arc<crate::engine::RuleSet>)>>,
    /// Without config/llm.yaml the fallback chain goes straight to a person.
    llm: crate::llm::LlmConfig,
    client: crate::llm::ClaudeClient,
    /// After an outage, no call until then: the items wait instead of each paying for
    /// the retries of a call that is bound to fail.
    paused_until: std::sync::Mutex<Option<chrono::DateTime<chrono::Utc>>>,
    /// The category list: an answer's category must be in it, and `understand/5`'s prompt
    /// and answer schema list it. Its hash is part of the stage version
    /// (`understand-2+<hash>`).
    categories: crate::categories::CategoryFile,
    /// For [`Understand::question`] only (the categories backfill): the gate an item still
    /// quarantined will be judged by again before it reaches this stage.
    regate: Option<crate::quality::Gate>,
}

type RulesToken = crate::rule_store::Token;

/// One API call, for its record.
#[derive(Clone, Copy)]
struct Call<'a> {
    item: &'a Item,
    settings: &'a crate::llm::LlmSettings,
    latency_ms: i32,
}

/// How long the LLM adapter pauses after a call failed for an outage or rate limit.
pub const LLM_PAUSE: chrono::Duration = chrono::Duration::minutes(1);

/// What the fallback chain decided for an item no rule fits.
enum Fallback {
    /// The answer, who decided it, the confidence, and whether it is new (an example to keep).
    Decided(crate::understanding::Understanding, String, f64, bool),
    Ask(&'static str, Option<serde_json::Value>),
}

/// `understand-2`: the groups' answer (categories slice K.3): people written to the
/// `private` schema, a flagged answer stops the item, a proposed category kept.
pub const UNDERSTAND_VERSION: &str = "understand-2";

/// Whether the item is in the rule's audit sample: the same answer every time for one item
/// and rule (a hash of both), about `rate` of items.
pub fn sampled(rule_id: &str, raw_item_id: i64, rate: f64) -> bool {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{rule_id}#{raw_item_id}").as_bytes());
    let value = u16::from_be_bytes([digest[0], digest[1]]);
    f64::from(value) < rate * 65536.0
}

/// Whether the item is one the rule was learned from (its provenance's `items`).
async fn learned_from(conn: &mut PgConnection, rule_id: &str, raw_item_id: i64) -> Result<bool, StageError> {
    let found: Option<bool> = sqlx::query_scalar(
        "SELECT coalesce(provenance->'items' @> to_jsonb($2::bigint), false) FROM pipeline.rules WHERE id = $1",
    )
    .bind(rule_id)
    .bind(raw_item_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(found.unwrap_or(false))
}

/// Records a rule's answer next to the fallback's (one per rule version, item and kind).
async fn record_audit(
    conn: &mut PgConnection,
    item: &Item,
    (rule_id, rule_version): (&str, i32),
    kind: &str,
    rule_output: &crate::understanding::Understanding,
    answer: &crate::understanding::Understanding,
    decided_by: &str,
) -> Result<(), StageError> {
    let encode = |u: &crate::understanding::Understanding| {
        serde_json::to_value(u).map_err(|e| StageError::new(format!("audit: {e}")))
    };
    sqlx::query(
        "INSERT INTO pipeline.rule_audits (rule_id, rule_version, raw_item_id, kind, agreed, rule_output,
             fallback_output, decided_by, audited_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (rule_id, rule_version, raw_item_id, kind) DO UPDATE SET agreed = EXCLUDED.agreed,
             rule_output = EXCLUDED.rule_output, fallback_output = EXCLUDED.fallback_output,
             decided_by = EXCLUDED.decided_by, audited_at = EXCLUDED.audited_at",
    )
    .bind(rule_id)
    .bind(rule_version)
    .bind(item.raw_item_id)
    .bind(kind)
    .bind(rule_output.agrees(answer))
    .bind(encode(rule_output)?)
    .bind(encode(answer)?)
    .bind(decided_by)
    .bind(item.now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum UnderstandSetupError {
    #[error(transparent)]
    Settings(#[from] crate::engine::SettingsError),
    #[error("{0}: no threshold for the understand task")]
    NoThreshold(String),
    #[error(transparent)]
    Sources(#[from] crate::reload::LoadError<crate::sources::SourcesError>),
    #[error(transparent)]
    Categories(#[from] crate::reload::LoadError<crate::categories::CategoriesError>),
    #[error("cannot set up the HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

/// An LLM reply whose category isn't in the list in force, or whose people name a contact
/// token the item doesn't have: invalid, like any other wrong field (the LLM is asked again
/// once, then a person).
pub fn checked(
    reply: crate::llm::Reply,
    response: &serde_json::Value,
    categories: &crate::categories::Categories,
    tokens: &crate::normalize::TokenMap,
) -> crate::llm::Reply {
    match reply {
        crate::llm::Reply::Answer(answer, confidence) => {
            let problem = categories
                .check(&answer.category)
                .and_then(|()| answer.check_tokens(tokens));
            match problem {
                Ok(()) => crate::llm::Reply::Answer(answer, confidence),
                Err(problem) => {
                    let text = crate::llm::read_answer::<crate::understanding::Understanding>(response)
                        .map(|(text, ..)| text)
                        .unwrap_or_default();
                    crate::llm::Reply::Invalid(text, problem)
                }
            }
        }
        other => other,
    }
}

/// Who an answer's people come from, by what decided it.
fn people_source(decided_by: &str) -> crate::people::Source {
    match decided_by.split_once(':').map(|(kind, _)| kind) {
        Some("rule") => crate::people::Source::Rule,
        Some("human") => crate::people::Source::Review,
        _ => crate::people::Source::Llm,
    }
}

impl Understand {
    /// `llm_yaml` may be missing: the LLM is then off and the fallback goes to a person.
    pub fn load(
        engine_yaml: &std::path::Path,
        categories_yaml: &std::path::Path,
        sources_yaml: &std::path::Path,
        llm_yaml: &std::path::Path,
    ) -> Result<Understand, UnderstandSetupError> {
        let settings = crate::engine::EngineSettings::from_file(engine_yaml)?;
        let threshold = settings
            .threshold("understand")
            .ok_or_else(|| UnderstandSetupError::NoThreshold(engine_yaml.display().to_string()))?;
        Ok(Understand {
            settings,
            threshold,
            sources: RegistryFile::load(sources_yaml, crate::sources::Registry::from_bytes)?,
            rules: std::sync::Mutex::new(None),
            llm: crate::llm::LlmConfig::new(llm_yaml),
            client: crate::llm::ClaudeClient::new()?,
            paused_until: std::sync::Mutex::new(None),
            categories: crate::categories::CategoryFile::load(categories_yaml)?,
            regate: None,
        })
    }

    /// The same stage, whose [`Understand::question`] asks about an item still quarantined
    /// with the ad signals `gate` gives it now, not those of its stored verdict: as a replay
    /// from the gate (the backfill's `ad_only`) will have them when the stage asks, so the
    /// question's hash matches and a batch's paid answer is found.
    #[must_use]
    pub fn regating(mut self, gate: crate::quality::Gate) -> Understand {
        self.regate = Some(gate);
        self
    }

    /// The fallback chain after the rules: the LLM when it is on and within the day's
    /// budget, else a person. An answer this model and prompt already gave for the item (a
    /// replay) is used again, not paid for twice. Every call is recorded in
    /// `pipeline.llm_calls`, outside the stage's transaction: the money is spent whatever
    /// happens to the item. An outage or rate limit after the retries is a transient error
    /// (the item is tried again later) and pauses the calls for [`LLM_PAUSE`].
    async fn fallback(
        &self,
        conn: &mut PgConnection,
        item: &Item,
        llm_item: &crate::llm::ItemForLlm<'_>,
        contexts: &[crate::llm::ContextForLlm],
        item_texts: &[&str],
        categories: &crate::categories::Categories,
    ) -> Result<Fallback, StageError> {
        let Some(state) = self.llm.get(item.now) else {
            return Ok(Fallback::Ask("no_rule", None));
        };
        let settings = match state.as_ref() {
            crate::llm::LlmState::Off(_) => return Ok(Fallback::Ask("no_llm", None)),
            crate::llm::LlmState::On(settings) => settings,
        };
        let by = format!(
            "llm:{}@{}",
            settings.understand.model,
            settings.understand_version()
        );
        // The ad-signal hint only for a prompt that knows what to do with it.
        let llm_item = &hinted(llm_item, settings);
        let masked = crate::llm::understand_block(llm_item, contexts);
        if let Some((output, confidence)) =
            earlier_answer(conn, item.raw_item_id, settings, categories, &masked.tokens).await?
        {
            return Ok(Fallback::Decided(output, by, confidence, false));
        }
        let block = masked.text;
        let tokens = &masked.tokens;
        // A batch replay's answer to this very question (slice 2.13): already paid for,
        // checked as a live answer is.
        let question = crate::llm::question_hash(&crate::llm::understand_request(
            settings, categories, &block, None,
        ));
        let batched: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT q.response FROM pipeline.batch_requests q JOIN pipeline.llm_batches b ON b.id = q.batch_id
              WHERE q.raw_item_id = $1 AND q.request_hash = $2 AND q.result = 'succeeded'
              ORDER BY b.answered_at DESC LIMIT 1",
        )
        .bind(item.raw_item_id)
        .bind(&question)
        .fetch_optional(&mut *conn)
        .await?
        .flatten();
        if let Some(response) = batched {
            match checked(
                crate::llm::parse_understanding(&response, item_texts),
                &response,
                categories,
                tokens,
            ) {
                crate::llm::Reply::Answer(answer, confidence) => {
                    if confidence >= settings.understand.confidence_threshold {
                        // As for a live answer: the answering model, or the one asked when the
                        // response doesn't say (the request named it).
                        let model = response["model"].as_str().unwrap_or(&settings.understand.model);
                        let by = format!("llm:{model}@{}", settings.understand_version());
                        return Ok(Fallback::Decided(answer, by, confidence, true));
                    }
                    let mut suggestion = serde_json::to_value(&answer)
                        .map_err(|e| StageError::new(format!("suggestion: {e}")))?;
                    suggestion["confidence"] = serde_json::json!(confidence);
                    return Ok(Fallback::Ask("unsure", Some(suggestion)));
                }
                // Refused or invalid in the batch: asked live, with the refusal fallback
                // and the retry a batch can't give.
                crate::llm::Reply::Refused | crate::llm::Reply::Invalid(..) => {}
            }
        }
        {
            let paused = self
                .paused_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(until) = *paused
                && item.now < until
            {
                return Err(StageError::transient(format!(
                    "Claude API: paused after an outage until {until}"
                )));
            }
        }
        // The day's spending. Read and spent without a lock: one worker runs the stage, so
        // no two calls race past the cap (an `llm eval` run checks the cap itself).
        let spent = crate::llm::spent_today(&item.pool, item.now).await?;
        if spent >= settings.daily_spend_cap_usd {
            tracing::warn!(
                spent,
                cap = settings.daily_spend_cap_usd,
                "llm_budget_spent: items go to a person until tomorrow"
            );
            return Ok(Fallback::Ask("budget", None));
        }

        let mut retry: Option<(String, String)> = None;
        loop {
            let body = crate::llm::understand_request(
                settings,
                categories,
                &block,
                retry.as_ref().map(|(t, p)| (t.as_str(), p.as_str())),
            );
            let started = std::time::Instant::now();
            let result = self.client.messages(settings, &body).await;
            let latency = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
            let call = Call {
                item,
                settings,
                latency_ms: latency,
            };
            let response = match result {
                Ok(response) => response,
                Err(crate::llm::CallError::Transient(err)) => {
                    let message = err.clone();
                    self.record_call(&call, None, "error", Some(&message)).await?;
                    let until = item.now + LLM_PAUSE;
                    *self
                        .paused_until
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(until);
                    tracing::warn!(error = %err, %until, "Claude API not answering; calls paused");
                    return Err(StageError::transient(format!("Claude API: {err}")));
                }
                Err(err) => {
                    tracing::error!(%err, "Claude API call failed; the item goes to a person");
                    self.record_call(&call, None, "error", Some(&err.to_string()))
                        .await?;
                    let reason = match err {
                        crate::llm::CallError::Unavailable(_) => "llm_unavailable",
                        _ => "llm_error",
                    };
                    return Ok(Fallback::Ask(reason, None));
                }
            };
            match checked(
                crate::llm::parse_understanding(&response.body, item_texts),
                &response.body,
                categories,
                tokens,
            ) {
                crate::llm::Reply::Answer(answer, confidence) => {
                    let sure = confidence >= settings.understand.confidence_threshold;
                    self.record_call(&call, Some(&response), if sure { "ok" } else { "unsure" }, None)
                        .await?;
                    if sure {
                        let model = response.body["model"]
                            .as_str()
                            .unwrap_or(&settings.understand.model);
                        let by = format!("llm:{model}@{}", settings.understand_version());
                        return Ok(Fallback::Decided(answer, by, confidence, true));
                    }
                    let mut suggestion = serde_json::to_value(&answer)
                        .map_err(|e| StageError::new(format!("suggestion: {e}")))?;
                    suggestion["confidence"] = serde_json::json!(confidence);
                    return Ok(Fallback::Ask("unsure", Some(suggestion)));
                }
                crate::llm::Reply::Refused => {
                    self.record_call(&call, Some(&response), "refused", None).await?;
                    return Ok(Fallback::Ask("refused", None));
                }
                crate::llm::Reply::Invalid(text, problem) => {
                    self.record_call(&call, Some(&response), "invalid", Some(&problem))
                        .await?;
                    if retry.is_some() {
                        return Ok(Fallback::Ask("invalid", None));
                    }
                    retry = Some((text, problem));
                }
            }
        }
    }

    /// Records a call in its own transaction, so the record outlives the stage's.
    async fn record_call(
        &self,
        call: &Call<'_>,
        response: Option<&crate::llm::Response>,
        outcome: &str,
        error: Option<&str>,
    ) -> Result<(), StageError> {
        let record = crate::llm::CallRecord {
            task: "understand",
            raw_item_id: Some(call.item.raw_item_id),
            settings: call.settings,
            model: &call.settings.understand.model,
            prompt_version: &call.settings.understand_version(),
            response,
            latency_ms: i64::from(call.latency_ms),
            outcome,
            error,
            called_at: call.item.now,
            batch: None,
        };
        crate::llm::record_call(&call.item.pool, &record).await?;
        Ok(())
    }

    /// Records how each shadow rule that covers the item compares with its answer, leaving
    /// out the items the rule was learned from (they would agree by construction).
    async fn try_shadow(
        &self,
        conn: &mut PgConnection,
        item: &Item,
        rules: &crate::engine::RuleSet,
        input: &crate::engine::UnderstandInput<'_>,
        answer: &crate::understanding::Understanding,
        decided_by: &str,
    ) -> Result<(), StageError> {
        for rule in &rules.shadow {
            if !rule.covers(input) {
                continue;
            }
            let Some(rule_output) = rule.apply(input) else {
                continue;
            };
            if learned_from(conn, &rule.id, item.raw_item_id).await? {
                continue;
            }
            record_audit(
                conn,
                item,
                (&rule.id, rule.version),
                "shadow",
                &rule_output,
                answer,
                decided_by,
            )
            .await?;
        }
        Ok(())
    }

    /// For a sample of an active rule's items (`audit_rate`, `audit_rate_first_week` in its
    /// first week), the LLM answers too; the comparison is recorded, and a rule whose
    /// precision falls below `demote_below` (over `demote_after_audits` or more) goes back
    /// to shadow. The item keeps the rule's answer. The sample is fixed per item and rule.
    #[allow(clippy::too_many_arguments)] // the item, the rule's answer, and what the LLM needs
    async fn audit(
        &self,
        conn: &mut PgConnection,
        item: &Item,
        rule_id: &str,
        version: i32,
        rule_output: &crate::understanding::Understanding,
        llm_item: &crate::llm::ItemForLlm<'_>,
        texts: &[&str],
        signature: &str,
        categories: &crate::categories::Categories,
    ) -> Result<(), StageError> {
        let learning = self.settings.learning;
        let approved: Option<chrono::DateTime<chrono::Utc>> =
            sqlx::query_scalar("SELECT approved_at FROM pipeline.rules WHERE id = $1")
                .bind(rule_id)
                .fetch_optional(&mut *conn)
                .await?
                .flatten();
        let first_week = approved.is_some_and(|at| item.now - at < chrono::Duration::days(7));
        let rate = if first_week {
            learning.audit_rate_first_week
        } else {
            learning.audit_rate
        };
        if !sampled(rule_id, item.raw_item_id, rate) || learned_from(conn, rule_id, item.raw_item_id).await? {
            return Ok(());
        }
        let fell = match self.fallback(conn, item, llm_item, &[], texts, categories).await {
            Ok(fell) => fell,
            // The rule decided the item already: an outage only costs this audit.
            Err(err) if err.transient => {
                tracing::warn!(rule_id, raw_item_id = item.raw_item_id, %err, "audit skipped: the LLM isn't answering");
                return Ok(());
            }
            Err(err) => return Err(err),
        };
        let (answer, by) = match fell {
            Fallback::Decided(answer, by, confidence, new) => {
                if new {
                    sqlx::query(
                        "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by, confidence,
                             created_at)
                         VALUES ('understand', $1, $2, $3, $4, $5, $6)",
                    )
                    .bind(item.raw_item_id)
                    .bind(signature)
                    .bind(serde_json::to_value(&answer).map_err(|e| StageError::new(format!("example: {e}")))?)
                    .bind(&by)
                    .bind(confidence)
                    .bind(item.now)
                    .execute(&mut *conn)
                    .await?;
                }
                (answer, by)
            }
            // No answer to compare with (no LLM, its budget, unsure): no audit this time.
            Fallback::Ask(..) => return Ok(()),
        };
        // Compared as the stage would file it: a proposal merged (or approved) since is
        // settled, so a rule giving the merged category isn't counted as disagreeing.
        let mut answer = answer;
        match settle_proposal(conn, &mut answer, categories).await {
            Ok(()) => {}
            // This worker's list lags an approval: no audit this time (the rule decided).
            Err(err) if err.transient => {
                tracing::warn!(rule_id, raw_item_id = item.raw_item_id, %err, "audit skipped");
                return Ok(());
            }
            Err(err) => return Err(err),
        }
        record_audit(conn, item, (rule_id, version), "audit", rule_output, &answer, &by).await?;
        let (_, _, audits, agreed) = crate::rule_store::figures(conn, rule_id).await?;
        #[allow(clippy::cast_precision_loss)] // counts of audits: far below 2^52
        let precision = if audits == 0 {
            1.0
        } else {
            agreed as f64 / audits as f64
        };
        if audits >= learning.demote_after_audits && precision < learning.demote_below {
            let demoted = sqlx::query(
                // A new version: its trial starts afresh, old audits don't count against it.
                "UPDATE pipeline.rules SET state = 'shadow', version = version + 1, updated_at = $2
                  WHERE id = $1 AND state = 'active'",
            )
            .bind(rule_id)
            .bind(item.now)
            .execute(&mut *conn)
            .await?
            .rows_affected();
            if demoted > 0 {
                tracing::warn!(
                    rule_id,
                    audits,
                    agreed,
                    "rule precision below the bar: back to shadow"
                );
                crate::rule_store::event(
                    conn,
                    rule_id,
                    "demoted",
                    serde_json::json!({"audits": audits, "agreed": agreed, "precision": precision}),
                    item.now,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// The active understand rules (and the shadow ones), compiled again only when they
    /// changed.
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
        let (mut set, invalid) = crate::engine::RuleSet::lenient(rules, self.threshold);
        let (shadow, unreadable_shadow) = crate::rule_store::in_state(conn, "understand", "shadow").await?;
        for err in &unreadable_shadow {
            tracing::error!(%err, "understand shadow rule left out");
        }
        for rule in &shadow {
            match crate::rules::CompiledRule::compile(rule) {
                Ok(compiled) => set.shadow.push(compiled),
                Err(err) => tracing::error!(%err, "understand shadow rule left out"),
            }
        }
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

/// An item as the understand stage reads it: the normalized text and its contexts.
struct Loaded {
    source_id: String,
    title: Option<String>,
    url: String,
    display_text: String,
    expanded_text: String,
    folded_text: String,
    admin_names: Vec<crate::admin::AdminName>,
    flags: Vec<String>,
    published_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The item's contexts (docs/specs/context-requests.md).
    contexts: Vec<crate::llm::ContextForLlm>,
    /// The gate's ad signals (a hint for `understand/5`).
    ad_signals: Vec<String>,
    /// The `flagged/*` category the gate gave it (a spam pattern), if any.
    gate_flagged: Option<String>,
}

impl Loaded {
    async fn read(conn: &mut PgConnection, raw_item_id: i64) -> Result<Loaded, StageError> {
        type Row = (
            String,
            Option<String>,
            String,
            String,
            String,
            String,
            serde_json::Value,
            Vec<String>,
            Option<chrono::DateTime<chrono::Utc>>,
            Vec<String>,
            Option<String>,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT r.source_id, r.title, r.url, n.display_text, n.expanded_text, n.folded_text, n.admin_names,
                    n.flags, r.published_at, coalesce(q.ad_signals, '{}'), q.category
               FROM pipeline.normalized_items n JOIN ingest.raw_items r ON r.id = n.raw_item_id
               LEFT JOIN pipeline.quality_verdicts q ON q.raw_item_id = n.raw_item_id
              WHERE n.raw_item_id = $1",
        )
        .bind(raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((
            source_id,
            title,
            url,
            display_text,
            expanded_text,
            folded_text,
            admin_json,
            flags,
            published_at,
            ad_signals,
            gate_flagged,
        )) = row
        else {
            return Err(StageError::new("no normalized item: replay from normalize"));
        };
        let admin_names: Vec<crate::admin::AdminName> = serde_json::from_value(admin_json)
            .map_err(|e| StageError::new(format!("stored administrative names are unreadable: {e}")))?;
        type ContextRow = (String, Option<String>, Option<String>, Option<i64>);
        let contexts: Vec<ContextRow> = sqlx::query_as(
            "SELECT c.kind, r.title, r.text, (r.engagement->>'reactions')::bigint
               FROM pipeline.item_contexts c
               JOIN ingest.raw_items r ON r.id = c.context_raw_item_id
              WHERE c.raw_item_id = $1 ORDER BY c.context_raw_item_id",
        )
        .bind(raw_item_id)
        .fetch_all(&mut *conn)
        .await?;
        let contexts = contexts
            .into_iter()
            .map(|(kind, title, text, reactions)| crate::llm::ContextForLlm {
                kind,
                text: [title, text].into_iter().flatten().collect::<Vec<_>>().join("\n"),
                reactions,
            })
            .collect();
        Ok(Loaded {
            source_id,
            title,
            url,
            display_text,
            expanded_text,
            folded_text,
            admin_names,
            flags,
            published_at,
            contexts,
            ad_signals,
            gate_flagged,
        })
    }

    fn llm_item(&self) -> crate::llm::ItemForLlm<'_> {
        crate::llm::ItemForLlm {
            source_id: &self.source_id,
            published_at: self.published_at,
            text: &self.display_text,
            ad_signals: &self.ad_signals,
        }
    }
}

/// The item as the LLM is told about it with these settings: the ad-signal hint only for a
/// prompt that lists the categories (`understand/5` on).
fn hinted<'a>(
    item: &crate::llm::ItemForLlm<'a>,
    settings: &crate::llm::LlmSettings,
) -> crate::llm::ItemForLlm<'a> {
    let mut item = item.clone();
    if !settings.lists_categories() {
        item.ad_signals = &[];
    }
    item
}

/// The contact tokens of an item as the understand stage masks it (its text, then its
/// contexts): what an answer's people may name. For the review queue, which checks a
/// person's answer against them.
pub async fn understand_tokens(
    conn: &mut PgConnection,
    raw_item_id: i64,
) -> Result<crate::normalize::TokenMap, StageError> {
    let loaded = Loaded::read(conn, raw_item_id).await?;
    Ok(crate::llm::understand_block(&loaded.llm_item(), &loaded.contexts).tokens)
}

/// The texts a place the LLM names may be written as: the item as written, as the
/// normalizer expanded an abbreviation ("TP.HCM"), or its contexts; folded.
fn item_texts(display_text: &str, folded_text: &str, contexts: &[crate::llm::ContextForLlm]) -> Vec<String> {
    let mut texts = vec![crate::normalize::fold(display_text), folded_text.to_string()];
    texts.extend(contexts.iter().map(|c| crate::normalize::fold(&c.text)));
    texts
}

/// A person's answer, from before a replay or just given (after the latest context).
async fn human_answer(
    conn: &mut PgConnection,
    raw_item_id: i64,
) -> Result<Option<(serde_json::Value, String)>, StageError> {
    Ok(sqlx::query_as(
        "SELECT output, decided_by FROM pipeline.examples
          WHERE task = 'understand' AND raw_item_id = $1 AND decided_by LIKE 'human:%'
            AND created_at >= coalesce((SELECT max(attached_at) FROM pipeline.item_contexts
                                         WHERE raw_item_id = $1), '-infinity')
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(raw_item_id)
    .fetch_optional(&mut *conn)
    .await?)
}

/// An answer that files the item under its group's `other` with a proposed category the
/// operator has decided on since (`pipeline categories approve`, K.6): approved (the
/// category is listed now), it is filed under it; merged into another category of its group
/// (`--into`), under that one. Either way the proposal is settled and no longer stored.
/// Rejected or not decided: left as it is. A stored LLM answer is still used again (the LLM
/// is asked again only for an approved category, by [`earlier_answer`]): a person's answer,
/// a rule's, or the LLM's for a merged proposal moves without a call.
async fn settle_proposal(
    conn: &mut PgConnection,
    output: &mut crate::understanding::Understanding,
    categories: &crate::categories::Categories,
) -> Result<(), StageError> {
    let Some(proposal) = &output.proposed_category else {
        return Ok(());
    };
    let proposed = format!("{}/{}", output.group.id(), proposal.slug);
    let filed = if categories.contains(&proposed) {
        Some(proposed)
    } else {
        let decided: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT decision, into_category FROM pipeline.category_proposals WHERE category = $1",
        )
        .bind(&proposed)
        .fetch_optional(&mut *conn)
        .await?;
        let into = match decided {
            Some((decision, _)) if decision == "approved" => return Err(lagging(&proposed)),
            Some((_, into)) => into,
            None => None,
        };
        // Only into a category of its group still listed (people stay as the group needs).
        into.filter(|c| categories.contains(c) && crate::categories::group_of(c) == Some(output.group))
    };
    if let Some(category) = filed {
        output.category = category;
        output.proposed_category = None;
    }
    Ok(())
}

/// A category approved (`pipeline.category_proposals`) that this worker's list doesn't
/// have yet: it re-reads `categories.yaml` within a minute, so the item waits (a transient
/// error, retried after its backoff) rather than being filed under `other` again.
fn lagging(proposed: &str) -> StageError {
    StageError::transient(format!(
        "{proposed} was approved, but this worker's categories.yaml doesn't list it yet: retried after its re-read"
    ))
}

/// Before anything is asked: the item's stored understanding proposes a category approved
/// since that this worker's list lacks (an approval's replay reaching a worker that hasn't
/// re-read the file): a transient error, so no LLM call is made with the old list.
async fn approved_not_listed(
    conn: &mut PgConnection,
    raw_item_id: i64,
    categories: &crate::categories::Categories,
) -> Result<(), StageError> {
    let approved: Option<String> = sqlx::query_scalar(
        "SELECT d.category FROM pipeline.understandings u
           JOIN pipeline.category_proposals d
             ON d.category = split_part(u.category, '/', 1) || '/' || (u.proposed_category->>'slug')
          WHERE u.raw_item_id = $1 AND d.decision = 'approved'",
    )
    .bind(raw_item_id)
    .fetch_optional(&mut *conn)
    .await?;
    match approved {
        Some(id) if !categories.contains(&id) => Err(lagging(&id)),
        _ => Ok(()),
    }
}

/// A sure answer this model and prompt already gave for the item (a replay), after its
/// latest context: used again, not paid for twice.
async fn earlier_answer(
    conn: &mut PgConnection,
    raw_item_id: i64,
    settings: &crate::llm::LlmSettings,
    categories: &crate::categories::Categories,
    tokens: &crate::normalize::TokenMap,
) -> Result<Option<(crate::understanding::Understanding, f64)>, StageError> {
    let by = format!(
        "llm:{}@{}",
        settings.understand.model,
        settings.understand_version()
    );
    let earlier: Option<(serde_json::Value, Option<f64>)> = sqlx::query_as(
        "SELECT output, confidence FROM pipeline.examples
          WHERE task = 'understand' AND raw_item_id = $1 AND decided_by = $2
            AND created_at >= coalesce((SELECT max(attached_at) FROM pipeline.item_contexts
                                         WHERE raw_item_id = $1), '-infinity')
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(raw_item_id)
    .bind(&by)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((output, confidence)) = earlier else {
        return Ok(None);
    };
    let output = crate::understanding::Understanding::from_answer(&output)
        .map_err(|e| StageError::new(format!("stored LLM answer: {e}")))?;
    // Its category taken out of the list since, or a token the item's masking no longer
    // gives (a context's text changed): asked again.
    if !categories.contains(&output.category) || output.check_tokens(tokens).is_err() {
        return Ok(None);
    }
    // It proposed a category that has been approved since (K.6): asked again, so it moves
    // into it.
    if let Some(proposal) = &output.proposed_category
        && categories.contains(&format!("{}/{}", output.group.id(), proposal.slug))
    {
        return Ok(None);
    }
    let confidence = confidence.unwrap_or(settings.understand.confidence_threshold);
    Ok((confidence >= settings.understand.confidence_threshold).then_some((output, confidence)))
}

/// The question the stage would ask the LLM about an item now (for a batch replay).
#[derive(Debug, Clone)]
pub struct LlmQuestion {
    /// The Messages request, without the refusal fallback (batches don't take it).
    pub request: serde_json::Value,
    /// [`crate::llm::question_hash`] of the request: how the stage finds the answer.
    pub hash: String,
    /// The texts a place in the answer must be written in, folded.
    pub item_texts: Vec<String>,
}

impl Understand {
    /// The LLM settings in force now, when the LLM is on.
    pub fn llm_settings(&self, now: chrono::DateTime<chrono::Utc>) -> Option<Arc<crate::llm::LlmState>> {
        self.llm.get(now)
    }

    /// What the stage would ask the LLM about the item if it ran now, or `None` when it
    /// wouldn't ask: a person answered, a rule decides it, or the LLM already gave a sure
    /// answer to this model and prompt. With [`Understand::regating`], a quarantined item is
    /// asked about with the ad signals that gate gives it now.
    pub async fn question(
        &self,
        conn: &mut PgConnection,
        settings: &crate::llm::LlmSettings,
        raw_item_id: i64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<LlmQuestion>, StageError> {
        let mut loaded = Loaded::read(conn, raw_item_id).await?;
        if loaded.gate_flagged.is_some() || human_answer(conn, raw_item_id).await?.is_some() {
            return Ok(None);
        }
        if let Some(gate) = &self.regate {
            let state: Option<String> =
                sqlx::query_scalar("SELECT state FROM pipeline.item_states WHERE raw_item_id = $1")
                    .bind(raw_item_id)
                    .fetch_optional(&mut *conn)
                    .await?;
            if state.as_deref() == Some("quarantined") {
                loaded.ad_signals = gate.ad_signals(&loaded.folded_text, &loaded.flags);
            }
        }
        let categories = self.categories.get(conn, now).await;
        let masked = crate::llm::understand_block(&hinted(&loaded.llm_item(), settings), &loaded.contexts);
        if loaded.contexts.is_empty() {
            let rules = self.rules(conn).await?;
            let sources = self.sources.get(now);
            let input = crate::engine::UnderstandInput {
                source_id: &loaded.source_id,
                platform: sources.platform(&loaded.source_id),
                folded_text: &loaded.folded_text,
                expanded_text: &loaded.expanded_text,
                has_admin_names: !loaded.admin_names.is_empty(),
                tokens: &masked.tokens,
            };
            if rules
                .decide(&input)
                .is_some_and(|d| categories.contains(&d.output.category))
            {
                return Ok(None);
            }
        }
        if earlier_answer(conn, raw_item_id, settings, &categories, &masked.tokens)
            .await?
            .is_some()
        {
            return Ok(None);
        }
        let request = crate::llm::batch_request(&crate::llm::understand_request(
            settings,
            &categories,
            &masked.text,
            None,
        ));
        let hash = crate::llm::question_hash(&request);
        Ok(Some(LlmQuestion {
            request,
            hash,
            item_texts: item_texts(&loaded.display_text, &loaded.folded_text, &loaded.contexts),
        }))
    }
}

#[async_trait]
impl Stage for Understand {
    fn name(&self) -> &str {
        "understand"
    }

    /// The version with the category list in force when last checked: after an edit of
    /// `categories.yaml` it lags (for up to the minute until the next check, which happens
    /// in `process`) behind the version `process` stamps on items, which is the one lineage
    /// keeps.
    fn version(&self) -> String {
        format!("{UNDERSTAND_VERSION}+{}", self.categories.current().hash)
    }

    fn input(&self) -> State {
        State::Canonical
    }

    fn outputs(&self) -> &[State] {
        &[State::Understood, State::InReview, State::Flagged]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        let Loaded {
            source_id,
            title,
            url,
            display_text,
            expanded_text,
            folded_text,
            admin_names,
            flags,
            published_at,
            contexts,
            ad_signals,
            gate_flagged,
        } = Loaded::read(conn, item.raw_item_id).await?;
        let signature = crate::engine::signature(&self.settings, &source_id, &folded_text, &admin_names);
        let sources = self.sources.get(item.now);
        let categories = self.categories.get(conn, item.now).await;
        let version = format!("{UNDERSTAND_VERSION}+{}", categories.hash);
        // Flagged by the gate (a replay from understand reaches it too): it goes no further,
        // and costs nothing.
        if gate_flagged.is_some() {
            return Ok(Done::new(State::Flagged, version.as_str()));
        }
        // An approval's replay reaching this worker before it re-read categories.yaml waits.
        approved_not_listed(conn, item.raw_item_id, &categories).await?;
        // The item and its contexts masked as the LLM sees them (without the hint): what a
        // reviewer is shown, and the tokens an answer's people may name.
        let masked = crate::llm::understand_block(
            &crate::llm::ItemForLlm {
                source_id: &source_id,
                published_at,
                text: &display_text,
                ad_signals: &[],
            },
            &contexts,
        );

        let mut asked: Option<(&'static str, Option<serde_json::Value>)> = None;
        // Context fetched for the item (docs/specs/context-requests.md): it was asked for
        // because the item had no place, so neither a rule (which reads the item's text
        // only) nor an answer given before it decides the item now.
        let has_context = !contexts.is_empty();
        // 1. A person's answer, from before a replay or just given (after the latest context).
        let person = match human_answer(conn, item.raw_item_id).await? {
            Some((stored, decided_by)) => {
                // A person's answer that no longer fits the item (its text changed since,
                // and a token is gone; or the checks are stricter now) is asked again.
                match crate::understanding::Understanding::from_answer(&stored)
                    .map_err(|e| e.to_string())
                    .and_then(|o| o.check_tokens(&masked.tokens).map(|()| o))
                {
                    Err(problem) => {
                        tracing::warn!(
                            raw_item_id = item.raw_item_id,
                            decided_by,
                            problem,
                            "a person's answer no longer fits the item: asked again"
                        );
                        asked = Some(("invalid", Some(stored)));
                        None
                    }
                    Ok(output) => Some((output, decided_by)),
                }
            }
            None => None,
        };
        let decided = match person {
            Some((mut output, decided_by)) => {
                // Answers are checked against the list when given, and a category in use
                // can't leave it; but a list loaded at startup may lack it (no older list
                // to keep): the answer is filed under its group's other.
                if !categories.contains(&output.category) {
                    let filed = categories.listed_or_other(&output.category);
                    tracing::warn!(
                        raw_item_id = item.raw_item_id,
                        category = output.category,
                        filed,
                        "a person's answer names a category no longer listed; filed under its group's other"
                    );
                    output.category = filed;
                }
                Some((output, decided_by, 1.0))
            }
            // The person's answer no longer fits: asked again, nobody else decides.
            None if asked.is_some() => None,
            None => {
                // 2. The rules.
                let rules = self.rules(conn).await?;
                let input = crate::engine::UnderstandInput {
                    source_id: &source_id,
                    platform: sources.platform(&source_id),
                    folded_text: &folded_text,
                    expanded_text: &expanded_text,
                    has_admin_names: !admin_names.is_empty(),
                    tokens: &masked.tokens,
                };
                let ruled = if has_context { None } else { rules.decide(&input) };
                // A rule whose category left the list doesn't decide (a category a rule
                // uses can't leave it: this is a rule loaded around that check).
                let ruled = ruled.filter(|d| match categories.check(&d.output.category) {
                    Ok(()) => true,
                    Err(err) => {
                        tracing::error!(rule = %d.rule_id, %err, "understand rule left out");
                        false
                    }
                });
                match ruled {
                    Some(decision) => {
                        sqlx::query("UPDATE pipeline.rules SET applied = applied + 1 WHERE id = $1")
                            .bind(&decision.rule_id)
                            .execute(&mut *conn)
                            .await?;
                        let by = format!("rule:{}@{}", decision.rule_id, decision.rule_version);
                        Some((decision.output, by, decision.confidence))
                    }
                    // 3. The fallback chain: the LLM, then a person.
                    None => {
                        let llm_item = crate::llm::ItemForLlm {
                            source_id: &source_id,
                            published_at,
                            text: &display_text,
                            ad_signals: &ad_signals,
                        };
                        let owned = item_texts(&display_text, &folded_text, &contexts);
                        let texts: Vec<&str> = owned.iter().map(String::as_str).collect();
                        match self
                            .fallback(conn, item, &llm_item, &contexts, &texts, &categories)
                            .await?
                        {
                            Fallback::Decided(output, by, confidence, new) => {
                                if new {
                                    // A fallback result: kept as an example for learning rules.
                                    sqlx::query(
                                        "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by,
                                             confidence, created_at)
                                         VALUES ('understand', $1, $2, $3, $4, $5, $6)",
                                    )
                                    .bind(item.raw_item_id)
                                    .bind(&signature)
                                    .bind(
                                        serde_json::to_value(&output)
                                            .map_err(|e| StageError::new(format!("example: {e}")))?,
                                    )
                                    .bind(&by)
                                    .bind(confidence)
                                    .bind(item.now)
                                    .execute(&mut *conn)
                                    .await?;
                                }
                                Some((output, by, confidence))
                            }
                            Fallback::Ask(reason, suggestion) => {
                                asked = Some((reason, suggestion));
                                None
                            }
                        }
                    }
                }
            }
        };

        let Some((mut output, decided_by, confidence)) = decided else {
            let (reason, suggestion) = asked.unwrap_or(("no_rule", None));
            // Masked, like the LLM's: a person's answer names contacts by their tokens. The
            // title (the display text's first line) and the expanded text write the same
            // numbers, so they get the same tokens.
            let mut masker = crate::normalize::Masker::default();
            masker.mask(&display_text);
            let question = serde_json::json!({
                "source_id": source_id,
                "url": url,
                "title": title.as_deref().map(|t| masker.mask(t)),
                "text": masked.item_text,
                "expanded_text": masker.mask(&expanded_text),
                "ad_signals": ad_signals,
                "admin_names": admin_names.iter().map(|a| a.phrase.clone()).collect::<Vec<_>>(),
                "flags": flags,
            });
            let ask = crate::review::Ask {
                task: "understand",
                raw_item_id: item.raw_item_id,
                signature: &signature,
                input: &question,
                reason,
                suggestion: suggestion.as_ref(),
            };
            crate::review::ask(conn, ask, item.now).await?;
            return Ok(Done::new(State::InReview, version.as_str()));
        };
        // A proposal the operator has decided on since (K.6): filed under its category.
        settle_proposal(conn, &mut output, &categories).await?;
        // The learning loop: shadow rules tried against the LLM's or a person's answer; a
        // sample of an active rule's items also answered by the LLM (an audit).
        {
            let rules = self.rules(conn).await?;
            let input = crate::engine::UnderstandInput {
                source_id: &source_id,
                platform: sources.platform(&source_id),
                folded_text: &folded_text,
                expanded_text: &expanded_text,
                has_admin_names: !admin_names.is_empty(),
                tokens: &masked.tokens,
            };
            // Items with context aren't a rule's to decide: no shadow trial on them.
            if !has_context && (decided_by.starts_with("llm:") || decided_by.starts_with("human:")) {
                self.try_shadow(conn, item, &rules, &input, &output, &decided_by)
                    .await?;
            } else if let Some((rule_id, rule_version)) = decided_by
                .strip_prefix("rule:")
                .and_then(|r| r.rsplit_once('@'))
                .and_then(|(id, v)| v.parse::<i32>().ok().map(|v| (id.to_string(), v)))
            {
                let llm_item = crate::llm::ItemForLlm {
                    source_id: &source_id,
                    published_at,
                    text: &display_text,
                    ad_signals: &ad_signals,
                };
                let display_folded = crate::normalize::fold(&display_text);
                let texts = [display_folded.as_str(), folded_text.as_str()];
                self.audit(
                    conn,
                    item,
                    &rule_id,
                    rule_version,
                    &output,
                    &llm_item,
                    &texts,
                    &signature,
                    &categories,
                )
                .await?;
            }
        }
        // Decided after all (a rule, after a replay): an open question is moot.
        crate::review::withdraw(conn, "understand", item.raw_item_id, item.now).await?;
        // The people, their tokens swapped for the item's values (checked when the answer
        // was given; a token gone since, as a context's text changed, fails the item).
        let people = match &output.people {
            Some(people) => Some(
                crate::people::resolve(people, &[], &masked.tokens)
                    .map_err(|err| StageError::new(format!("the answer's people: {err}")))?,
            ),
            None => None,
        };
        let before: Option<String> =
            sqlx::query_scalar("SELECT category FROM pipeline.understandings WHERE raw_item_id = $1")
                .bind(item.raw_item_id)
                .fetch_optional(&mut *conn)
                .await?;
        sqlx::query(
            "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
                 decided_by, confidence, signature, stage_version, understood_at, contexts_through, proposed_category)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                     (SELECT max(attached_at) FROM pipeline.item_contexts WHERE raw_item_id = $1), $12)
             ON CONFLICT (raw_item_id) DO UPDATE SET
                 category = EXCLUDED.category, summary = EXCLUDED.summary, mentions = EXCLUDED.mentions,
                 status = EXCLUDED.status, needs_location = EXCLUDED.needs_location,
                 decided_by = EXCLUDED.decided_by, confidence = EXCLUDED.confidence,
                 signature = EXCLUDED.signature, stage_version = EXCLUDED.stage_version,
                 understood_at = EXCLUDED.understood_at, contexts_through = EXCLUDED.contexts_through,
                 proposed_category = EXCLUDED.proposed_category",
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
        .bind(&version)
        .bind(item.now)
        .bind(
            output
                .proposed_category
                .as_ref()
                .map(serde_json::to_value)
                .transpose()
                .map_err(|e| StageError::new(format!("proposed_category: {e}")))?,
        )
        .execute(&mut *conn)
        .await?;
        // The item version's people rows: replaced by the answer's (news has none); an
        // answer of news after one that had people removes theirs.
        let before_group =
            before.and_then(|c| crate::categories::group_of(&crate::categories::from_legacy(&c)));
        let had_people = before_group.is_some_and(|g| g.people_required());
        if people.is_some() || had_people {
            crate::people::replace(
                conn,
                item.raw_item_id,
                people_source(&decided_by),
                &decided_by,
                item.now,
                &people.unwrap_or_default(),
            )
            .await?;
        }
        // Flagged by the answer: it goes no further, as one the gate flags. On a replay it
        // leaves its story and its publication, its copies go back to the duplicate
        // detector, and open questions about it are withdrawn.
        // Flagged before (this stage or a person) and not now: its copies, flagged after it,
        // go back to the duplicate detector.
        let was_flagged = before_group == Some(crate::categories::Group::Flagged);
        if was_flagged && output.group != crate::categories::Group::Flagged {
            let reason = format!(
                "understand: its original {} is no longer flagged",
                item.raw_item_id
            );
            crate::assemble::release_duplicates(conn, &categories, item.raw_item_id, &reason, item.now)
                .await?;
        }
        if output.group == crate::categories::Group::Flagged {
            crate::assemble::withdraw_item(conn, &categories, item.raw_item_id, item.now).await?;
            let reason = format!("understand: its original {} was flagged", item.raw_item_id);
            crate::assemble::release_duplicates(conn, &categories, item.raw_item_id, &reason, item.now)
                .await?;
            for task in ["pick_candidate", "same_story"] {
                crate::review::withdraw(conn, task, item.raw_item_id, item.now).await?;
            }
            return Ok(Done::new(State::Flagged, version.as_str()));
        }
        Ok(Done::new(State::Understood, version.as_str()))
    }
}
