//! Context requests, the pipeline's side (docs/specs/context-requests.md; slice C.1): asking
//! for more about items that have no place, and taking in the answers.
//!
//! A tick, at time `now` (one at a time across workers):
//! 1. **Round 0** for each unplaced item (understanding `needs_location`, past resolve, not
//!    yet asked, not settled): its targets are its context offers (from its platform
//!    module, in the inbox) and the links in its text, normalized. Each target is matched
//!    against the resolver catalog (enabled resolvers that accept it and produce what it
//!    offers, the most specific host first) and given to the first policy entry that uses
//!    one of them and whose conditions hold (`min_comments`, `daily_cap`). The targets
//!    given to a resolver make one request for it in the ledger. Every target's fate is
//!    recorded: `requested`, `no_resolver`, `not_in_policy`, `below_hint`, `cap` or
//!    `too_old`; an item with no target at all gets one `no_target` row, so it is asked
//!    about once.
//! 2. **Answers** (oldest first), each in one transaction that acknowledges it first (only
//!    while still `answered`: one worker takes it), closing the request for good. A
//!    `resolved` answer's contexts are attached to the item, which is understood again
//!    (back to `canonical`, logged as a replay, if it is past understanding and still
//!    needs a location). When every request of the item's round is acknowledged and none
//!    attached anything, the item settles as unplaced (`context_outcomes`), with each
//!    target's reason.
//!
//! Targets that went nowhere for reasons that may change (`no_resolver`, `not_in_policy`,
//! `cap`, `below_hint`) are considered again an hour later, while the item is young enough.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use crate::config::{ConfigFileError, decode_yaml};

/// How long before a target that went nowhere (no resolver, not in the policy, the cap) is
/// considered again, while the item is young enough.
const RECONSIDER: Duration = Duration::hours(1);

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyEntry {
    pub resolver: String,
    pub produces: Vec<String>,
    #[serde(default)]
    pub min_comments: Option<i64>,
    pub daily_cap: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextSettings {
    version: u32,
    pub interval_seconds: u64,
    pub max_age_hours: u32,
    pub max_depth: u32,
    pub policy: Vec<PolicyEntry>,
}

#[derive(Debug, thiserror::Error)]
pub enum ContextConfigError {
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

impl ContextSettings {
    pub fn from_file(path: &Path) -> Result<ContextSettings, ContextConfigError> {
        let bytes = std::fs::read(path).map_err(|source| ContextConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let settings: ContextSettings = decode_yaml(path, bytes)?;
        let invalid = |problem: String| ContextConfigError::Invalid {
            path: path.to_path_buf(),
            problem,
        };
        if settings.version != 1 {
            return Err(invalid("version must be 1".into()));
        }
        if settings.interval_seconds == 0 || settings.max_age_hours == 0 {
            return Err(invalid(
                "interval_seconds and max_age_hours must be at least 1".into(),
            ));
        }
        for (i, entry) in settings.policy.iter().enumerate() {
            if entry.resolver.trim().is_empty() || entry.produces.is_empty() || entry.daily_cap < 0 {
                return Err(invalid(format!(
                    "policy #{}: a resolver, what it produces and a daily_cap of 0 or more",
                    i + 1
                )));
            }
        }
        Ok(settings)
    }

    fn max_age(&self) -> Duration {
        Duration::hours(i64::from(self.max_age_hours))
    }
}

/// One resolver in the catalog ingestion publishes.
#[derive(Debug, Clone)]
pub struct CatalogEntry {
    pub id: String,
    pub accepts: Vec<Value>,
    pub produces: Vec<String>,
}

impl CatalogEntry {
    /// How specifically it accepts the target (higher first), or `None`.
    pub fn accepts(&self, target: &Value) -> Option<u8> {
        if let Some(post) = target.get("post") {
            let platform = post.get("platform").and_then(Value::as_str)?;
            return self
                .accepts
                .iter()
                .filter_map(|a| a.get("post").and_then(Value::as_array))
                .any(|platforms| platforms.iter().any(|p| p.as_str() == Some(platform)))
                .then_some(3);
        }
        let url = target.get("url").and_then(Value::as_str)?;
        let host = reqwest::Url::parse(url).ok()?.host_str()?.to_lowercase();
        let mut best = None;
        for accept in self.accepts.iter().filter_map(|a| a.get("url")) {
            let patterns = |key: &str| -> Vec<String> {
                accept
                    .get(key)
                    .and_then(Value::as_array)
                    .map(|v| {
                        v.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_lowercase)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            if patterns("except")
                .iter()
                .any(|p| host_matches(p, &host).is_some())
            {
                continue;
            }
            let found = patterns("hosts")
                .iter()
                .filter_map(|p| host_matches(p, &host))
                .max();
            best = best.max(found);
        }
        best
    }
}

/// How a host pattern matches a host: exactly (3), as `*.domain` (2), as `*` (1).
fn host_matches(pattern: &str, host: &str) -> Option<u8> {
    if pattern == "*" {
        return Some(1);
    }
    if let Some(domain) = pattern.strip_prefix("*.") {
        return (host == domain || host.ends_with(&format!(".{domain}"))).then_some(2);
    }
    (pattern == host).then_some(3)
}

/// A target with what it offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub target: Value,
    pub produces: String,
    pub hint: Value,
}

/// Where a target went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    Requested(String),
    NoResolver,
    NotInPolicy,
    BelowHint,
    Cap,
}

impl Fate {
    fn name(&self) -> &'static str {
        match self {
            Fate::Requested(_) => "requested",
            Fate::NoResolver => "no_resolver",
            Fate::NotInPolicy => "not_in_policy",
            Fate::BelowHint => "below_hint",
            Fate::Cap => "cap",
        }
    }
}

/// An item's targets: its offers, then the links in its text (not its own page), without
/// repeats. A link to a Facebook post produces a post; any other link an article.
pub fn targets(offers: &Value, text: &str, own_url: &str) -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    let mut push = |t: Target| {
        if !out
            .iter()
            .any(|o| o.target == t.target && o.produces == t.produces)
        {
            out.push(t);
        }
    };
    for offer in offers.as_array().into_iter().flatten() {
        if let (Some(target), Some(produces)) =
            (offer.get("target"), offer.get("produces").and_then(Value::as_str))
        {
            push(Target {
                target: target.clone(),
                produces: produces.to_string(),
                hint: offer.get("hint").cloned().unwrap_or(Value::Null),
            });
        }
    }
    let own = crate::urls::normalize(own_url);
    for link in crate::urls::links_in(text) {
        if Some(&link) == own.as_ref() {
            continue;
        }
        let produces = if link.starts_with("https://www.facebook.com/") {
            "post"
        } else {
            "article"
        };
        push(Target {
            target: serde_json::json!({"url": link}),
            produces: produces.to_string(),
            hint: Value::Null,
        });
    }
    out
}

/// The fate of each target under the catalog and the policy, given how many targets each
/// policy entry has taken today (updated as targets are assigned).
pub fn assign(
    targets: &[Target],
    catalog: &[CatalogEntry],
    policy: &[PolicyEntry],
    used: &mut [i64],
) -> Vec<Fate> {
    targets
        .iter()
        .map(|t| {
            let accepting: Vec<(&CatalogEntry, u8)> = catalog
                .iter()
                .filter(|c| c.produces.contains(&t.produces))
                .filter_map(|c| c.accepts(&t.target).map(|s| (c, s)))
                .collect();
            if accepting.is_empty() {
                return Fate::NoResolver;
            }
            // Policy entries that use an accepting resolver for this kind: the most
            // specific resolver first, then the policy's order.
            let mut usable: Vec<(usize, u8)> = policy
                .iter()
                .enumerate()
                .filter(|(_, p)| p.produces.contains(&t.produces))
                .filter_map(|(i, p)| {
                    accepting
                        .iter()
                        .find(|(c, _)| c.id == p.resolver)
                        .map(|(_, s)| (i, *s))
                })
                .collect();
            usable.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let mut fate = Fate::NotInPolicy;
            for (i, _) in usable {
                let entry = &policy[i];
                let comments = t.hint.get("comments").and_then(Value::as_i64).unwrap_or(0);
                if entry.min_comments.is_some_and(|min| comments < min) {
                    fate = Fate::BelowHint;
                    continue;
                }
                if used[i] >= entry.daily_cap {
                    fate = Fate::Cap;
                    continue;
                }
                used[i] += 1;
                return Fate::Requested(entry.resolver.clone());
            }
            fate
        })
        .collect()
}

/// What a tick did.
#[derive(Debug, Clone, Default)]
pub struct Tick {
    pub items_asked: usize,
    pub requests: usize,
    pub answers: usize,
    pub settled: usize,
}

/// One tick at `now` (see the module docs).
pub async fn tick(
    pool: &PgPool,
    settings: &ContextSettings,
    now: DateTime<Utc>,
) -> Result<Tick, sqlx::Error> {
    let mut tick = Tick::default();
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('pipeline.context'))")
        .execute(&mut *tx)
        .await?;
    request_round0(&mut tx, settings, now, &mut tick).await?;
    tx.commit().await?;
    take_answers(pool, now, &mut tick).await?;
    Ok(tick)
}

async fn request_round0(
    conn: &mut PgConnection,
    settings: &ContextSettings,
    now: DateTime<Utc>,
    tick: &mut Tick,
) -> Result<(), sqlx::Error> {
    type Row = (i64, String, Option<String>, Option<String>, Value, DateTime<Utc>);
    let items: Vec<Row> = sqlx::query_as(
        "SELECT s.raw_item_id, r.url, r.title, r.text, r.context_offers, coalesce(r.published_at, r.fetched_at)
           FROM pipeline.item_states s
           JOIN pipeline.understandings u ON u.raw_item_id = s.raw_item_id
           JOIN ingest.raw_items r ON r.id = s.raw_item_id
          WHERE s.state IN ('resolved', 'assembled', 'published') AND u.needs_location
            AND r.parent_external_id IS NULL
            -- not asked yet; or asked nothing, for reasons that may change (no resolver in
            -- the catalog yet, not in the policy, the cap), an hour ago or more
            AND NOT EXISTS (SELECT 1 FROM pipeline.context_targets t
                             WHERE t.raw_item_id = s.raw_item_id AND t.round = 0
                               AND (t.fate IN ('requested', 'too_old', 'no_target') OR t.decided_at > $1))
            AND NOT EXISTS (SELECT 1 FROM pipeline.context_outcomes o WHERE o.raw_item_id = s.raw_item_id)
          ORDER BY s.raw_item_id
          LIMIT 200",
    )
    .bind(now - RECONSIDER)
    .fetch_all(&mut *conn)
    .await?;
    if items.is_empty() {
        return Ok(());
    }
    let catalog: Vec<(String, Value, Vec<String>)> = sqlx::query_as(
        "SELECT id, accepts, produces FROM ingest.context_resolvers WHERE enabled ORDER BY id",
    )
    .fetch_all(&mut *conn)
    .await?;
    let catalog: Vec<CatalogEntry> = catalog
        .into_iter()
        .map(|(id, accepts, produces)| CatalogEntry {
            id,
            accepts: accepts.as_array().cloned().unwrap_or_default(),
            produces,
        })
        .collect();
    let mut used = Vec::with_capacity(settings.policy.len());
    for entry in &settings.policy {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pipeline.context_targets
              WHERE fate = 'requested' AND resolver = $1 AND produces = ANY($2) AND decided_at >= $3",
        )
        .bind(&entry.resolver)
        .bind(&entry.produces)
        .bind(crate::llm::day_start(now))
        .fetch_one(&mut *conn)
        .await?;
        used.push(count);
    }
    for (raw_item_id, url, title, text, offers, item_time) in items {
        tick.items_asked += 1;
        let body = format!("{} {}", title.unwrap_or_default(), text.unwrap_or_default());
        let found = targets(&offers, &body, &url);
        let record = |target: &Value, produces: &str, fate: &str, resolver: Option<&str>| {
            sqlx::query(
                "INSERT INTO pipeline.context_targets (raw_item_id, round, target, produces, fate, resolver, decided_at)
                 VALUES ($1, 0, $2, $3, $4, $5, $6)
                 ON CONFLICT (raw_item_id, round, target, produces) DO UPDATE
                     SET fate = EXCLUDED.fate, resolver = EXCLUDED.resolver, decided_at = EXCLUDED.decided_at",
            )
            .bind(raw_item_id)
            .bind(target.clone())
            .bind(produces.to_string())
            .bind(fate.to_string())
            .bind(resolver.map(str::to_string))
            .bind(now)
        };
        if found.is_empty() {
            record(&serde_json::json!({}), "", "no_target", None)
                .execute(&mut *conn)
                .await?;
            continue;
        }
        if item_time < now - settings.max_age() {
            for t in &found {
                record(&t.target, &t.produces, "too_old", None)
                    .execute(&mut *conn)
                    .await?;
            }
            continue;
        }
        let fates = assign(&found, &catalog, &settings.policy, &mut used);
        let mut by_resolver: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for (t, fate) in found.iter().zip(&fates) {
            let resolver = match fate {
                Fate::Requested(r) => Some(r.as_str()),
                _ => None,
            };
            record(&t.target, &t.produces, fate.name(), resolver)
                .execute(&mut *conn)
                .await?;
            if let Some(resolver) = resolver {
                let mut offer = serde_json::json!({"target": t.target, "produces": t.produces});
                if !t.hint.is_null() {
                    offer["hint"] = t.hint.clone();
                }
                by_resolver.entry(resolver.to_string()).or_default().push(offer);
            }
        }
        for (resolver, offers) in by_resolver {
            sqlx::query(
                "INSERT INTO ingest.context_requests (raw_item_id, round, resolver, targets, requested_at)
                 VALUES ($1, 0, $2, $3, $4) ON CONFLICT (raw_item_id, round, resolver) DO NOTHING",
            )
            .bind(raw_item_id)
            .bind(&resolver)
            .bind(Value::Array(offers))
            .bind(now)
            .execute(&mut *conn)
            .await?;
            tick.requests += 1;
        }
    }
    Ok(())
}

async fn take_answers(pool: &PgPool, now: DateTime<Utc>, tick: &mut Tick) -> Result<(), sqlx::Error> {
    let answered: Vec<(i64, i64, i32, Value)> = sqlx::query_as(
        "SELECT id, raw_item_id, round, answer FROM ingest.context_requests
          WHERE state = 'answered' ORDER BY answered_at, id LIMIT 200",
    )
    .fetch_all(pool)
    .await?;
    for (request_id, raw_item_id, round, answer) in answered {
        let mut tx = pool.begin().await?;
        // Acknowledged once: another worker that got here first wins, this one skips it.
        let acknowledged = sqlx::query(
            "UPDATE ingest.context_requests SET state = 'acknowledged', acknowledged_at = $2
              WHERE id = $1 AND state = 'answered'",
        )
        .bind(request_id)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if acknowledged == 0 {
            tx.rollback().await?;
            continue;
        }
        let mut attached = 0;
        if answer["outcome"] == "resolved" {
            for context in answer["contexts"].as_array().into_iter().flatten() {
                let (Some(context_id), Some(kind)) =
                    (context["raw_item_id"].as_i64(), context["kind"].as_str())
                else {
                    tracing::warn!(request_id, %context, "a resolved answer's context is unreadable; skipped");
                    continue;
                };
                attached += sqlx::query(
                    "INSERT INTO pipeline.item_contexts (raw_item_id, context_raw_item_id, kind, request_id, round,
                         attached_at)
                     VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
                )
                .bind(raw_item_id)
                .bind(context_id)
                .bind(kind)
                .bind(request_id)
                .bind(round)
                .bind(now)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            }
        }
        if attached > 0 {
            // Understood again with its context, if it still needs a place: a replay from
            // understand, logged like any other.
            let reset = sqlx::query(
                "UPDATE pipeline.item_states s SET state = 'canonical', attempts = 0, transient_failures = 0,
                     retry_at = NULL, last_error = NULL, updated_at = $2
                   FROM pipeline.understandings u
                  WHERE s.raw_item_id = $1 AND u.raw_item_id = s.raw_item_id AND u.needs_location
                    AND s.state IN ('understood', 'resolved', 'assembled', 'published')",
            )
            .bind(raw_item_id)
            .bind(now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if reset > 0 {
                sqlx::query(
                    "INSERT INTO pipeline.replays (stage, source_id, since, until, reason, items, replayed_at)
                     SELECT 'understand', r.source_id, r.first_seen_at, r.first_seen_at + interval '1 microsecond',
                            'context: request ' || $2, 1, $3
                       FROM ingest.raw_items r WHERE r.id = $1",
                )
                .bind(raw_item_id)
                .bind(request_id)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            }
        }
        tick.answers += 1;
        // The round is over and attached nothing: the item settles as unplaced.
        let round_answers: Vec<(String, String, Value)> = sqlx::query_as(
            "SELECT resolver, state, coalesce(answer, 'null'::jsonb) FROM ingest.context_requests
              WHERE raw_item_id = $1 AND round = $2",
        )
        .bind(raw_item_id)
        .bind(round)
        .fetch_all(&mut *tx)
        .await?;
        let all_closed = round_answers.iter().all(|(_, state, _)| state == "acknowledged");
        let got_context: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pipeline.item_contexts WHERE raw_item_id = $1 AND round = $2)",
        )
        .bind(raw_item_id)
        .bind(round)
        .fetch_one(&mut *tx)
        .await?;
        if all_closed && !got_context {
            let reasons: Vec<Value> = round_answers
                .iter()
                .flat_map(|(resolver, _, a)| {
                    a["targets"].as_array().cloned().unwrap_or_default().into_iter().map(move |t| {
                        serde_json::json!({"resolver": resolver, "target": t["target"], "result": t["result"],
                                           "reason": t["reason"]})
                    })
                })
                .collect();
            let settled = sqlx::query(
                "INSERT INTO pipeline.context_outcomes (raw_item_id, outcome, reasons, settled_at)
                 VALUES ($1, 'unresolvable', $2, $3) ON CONFLICT DO NOTHING",
            )
            .bind(raw_item_id)
            .bind(Value::Array(reasons))
            .bind(now)
            .execute(&mut *tx)
            .await?;
            // 0 or 1 rows: it fits.
            tick.settled += usize::try_from(settled.rows_affected()).unwrap_or(0);
        }
        tx.commit().await?;
    }
    Ok(())
}
