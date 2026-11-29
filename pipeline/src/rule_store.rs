//! The rule store (`pipeline.rules`): hand-written rule files loaded into it, the active
//! rules of a task read from it, rules retired.
//!
//! Loading a file is the approval of its rules (pipeline spec: hand-written rules may skip
//! shadow with explicit approval, and running the load is that approval). A rule whose
//! content changed gets the next version; unchanged rules are left alone.

use std::path::Path;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

use crate::rules::{CompiledRule, Rule, RuleError, RuleFile, RuleScope};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Rule(#[from] RuleError),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("rule {0}: cannot encode it: {1}")]
    Encode(String, serde_json::Error),
    #[error("rule {id} in the store is unreadable: {problem}")]
    Stored { id: String, problem: String },
    #[error("no rule {0:?}")]
    NoSuchRule(String),
    #[error(
        "rule {id} isn't ready for approval: {agreed} of {shadow} trial items agreed (--force to approve anyway)"
    )]
    NotReady { id: String, shadow: i64, agreed: i64 },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Loaded {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
}

/// A rule's output as stored: an understand template's old bare category id (`weather`,
/// from before the groups) as its news category, so what is stored is always `group/name`.
fn stored_output(task: &str, output: &serde_json::Value) -> serde_json::Value {
    let mut output = output.clone();
    if task == "understand"
        && let Some(category) = output.get("category").and_then(serde_json::Value::as_str)
    {
        output["category"] = serde_json::Value::String(crate::categories::from_legacy(category));
    }
    output
}

/// A rule as the store keeps it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct StoredRule {
    pub id: String,
    pub task: String,
    pub kind: String,
    pub scope_kind: String,
    pub scope_value: Option<String>,
    #[sqlx(rename = "match")]
    pub matcher: serde_json::Value,
    pub extract: serde_json::Value,
    pub output: serde_json::Value,
    pub confidence: f64,
    pub version: i32,
}

/// The columns [`StoredRule`] is read from.
pub const STORED_COLUMNS: &str =
    "id, task, kind, scope_kind, scope_value, match, extract, output, confidence, version";

impl StoredRule {
    fn from_rule(rule: &Rule) -> Result<StoredRule, StoreError> {
        let encode = |value: serde_json::Result<serde_json::Value>| {
            value.map_err(|e| StoreError::Encode(rule.id.clone(), e))
        };
        let (scope_kind, scope_value) = rule.scope.parts();
        Ok(StoredRule {
            id: rule.id.clone(),
            task: rule.task.clone(),
            kind: rule.kind.clone(),
            scope_kind: scope_kind.to_string(),
            scope_value: scope_value.map(String::from),
            matcher: encode(serde_json::to_value(&rule.matcher))?,
            extract: encode(serde_json::to_value(&rule.extract))?,
            output: stored_output(&rule.task, &rule.output),
            confidence: rule.confidence,
            version: rule.version,
        })
    }

    /// The same content, whatever the version.
    fn same_content(&self, other: &StoredRule) -> bool {
        StoredRule {
            version: 0,
            ..self.clone()
        } == StoredRule {
            version: 0,
            ..other.clone()
        }
    }

    /// Back to a rule (compiled by whoever uses it).
    pub fn into_rule(self) -> Result<Rule, StoreError> {
        let id = self.id.clone();
        let stored = |problem: String| StoreError::Stored {
            id: id.clone(),
            problem,
        };
        let rule = Rule {
            scope: RuleScope::from_parts(&self.scope_kind, self.scope_value).map_err(stored)?,
            matcher: serde_json::from_value(self.matcher).map_err(|e| stored(format!("match: {e}")))?,
            extract: serde_json::from_value(self.extract).map_err(|e| stored(format!("extract: {e}")))?,
            output: self.output,
            confidence: self.confidence,
            version: self.version,
            kind: self.kind,
            task: self.task,
            id: self.id,
        };
        Ok(rule)
    }
}

#[derive(Debug, sqlx::FromRow)]
struct StoredWithState {
    #[sqlx(flatten)]
    rule: StoredRule,
    state: String,
}

/// Loads (adds, or updates with a new version) every rule of a rule file, as approved.
pub async fn load_file(pool: &PgPool, path: &Path, now: DateTime<Utc>) -> Result<Loaded, StoreError> {
    let file = RuleFile::from_file(path)?;
    let author = format!(
        "human:{}",
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    );
    let provenance = serde_json::json!({ "author": author });
    let mut loaded = Loaded::default();
    let mut tx = pool.begin().await?;
    for rule in &file.rules {
        let new = StoredRule::from_rule(rule)?;
        let stored: Option<StoredWithState> = sqlx::query_as(&format!(
            "SELECT {STORED_COLUMNS}, state FROM pipeline.rules WHERE id = $1 FOR UPDATE"
        ))
        .bind(&rule.id)
        .fetch_optional(&mut *tx)
        .await?;
        // A rule still in the file is approved again by loading it, even after a retire:
        // to retire a hand-written rule for good, take it out of its file.
        match stored {
            Some(old) if old.state == "active" && old.rule.same_content(&new) => {
                loaded.unchanged += 1;
            }
            Some(_) => {
                sqlx::query(
                    "UPDATE pipeline.rules SET task = $2, kind = $3, scope_kind = $4, scope_value = $5, match = $6,
                         extract = $7, output = $8, confidence = $9, state = 'active', provenance = $10,
                         version = version + 1, updated_at = $11, approved_at = $11, retired_at = NULL
                      WHERE id = $1",
                )
                .bind(&new.id)
                .bind(&new.task)
                .bind(&new.kind)
                .bind(&new.scope_kind)
                .bind(&new.scope_value)
                .bind(&new.matcher)
                .bind(&new.extract)
                .bind(&new.output)
                .bind(new.confidence)
                .bind(&provenance)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                loaded.updated += 1;
            }
            None => {
                sqlx::query(
                    "INSERT INTO pipeline.rules (id, task, kind, scope_kind, scope_value, match, extract, output,
                         confidence, state, provenance, version, created_at, updated_at, approved_at)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'active', $10, 1, $11, $11, $11)",
                )
                .bind(&new.id)
                .bind(&new.task)
                .bind(&new.kind)
                .bind(&new.scope_kind)
                .bind(&new.scope_value)
                .bind(&new.matcher)
                .bind(&new.extract)
                .bind(&new.output)
                .bind(new.confidence)
                .bind(&provenance)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                loaded.added += 1;
            }
        }
    }
    tx.commit().await?;
    Ok(loaded)
}

/// The active rules of a task that read back, and what was wrong with the others (for the
/// caller to log: one unreadable rule must not stop the stage).
pub async fn active_in(
    conn: &mut PgConnection,
    task: &str,
) -> Result<(Vec<Rule>, Vec<StoreError>), sqlx::Error> {
    in_state(conn, task, "active").await
}

/// A task's rules in one state (`active`, `shadow`…) that read back, and what was wrong
/// with the others.
pub async fn in_state(
    conn: &mut PgConnection,
    task: &str,
    state: &str,
) -> Result<(Vec<Rule>, Vec<StoreError>), sqlx::Error> {
    let rows: Vec<StoredRule> = sqlx::query_as(&format!(
        "SELECT {STORED_COLUMNS} FROM pipeline.rules WHERE task = $1 AND state = $2 ORDER BY id"
    ))
    .bind(task)
    .bind(state)
    .fetch_all(conn)
    .await?;
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for row in rows {
        match row.into_rule() {
            Ok(rule) => good.push(rule),
            Err(err) => bad.push(err),
        }
    }
    Ok((good, bad))
}

/// The active rules of a task, all of them valid (an error otherwise).
pub async fn active(pool: &PgPool, task: &str) -> Result<Vec<Rule>, StoreError> {
    let mut conn = pool.acquire().await?;
    let (rules, mut problems) = active_in(&mut conn, task).await?;
    if let Some(problem) = problems.pop() {
        return Err(problem);
    }
    for rule in &rules {
        CompiledRule::compile(rule)?;
    }
    Ok(rules)
}

/// The cache token of a task's active rules.
pub type Token = (i64, Option<DateTime<Utc>>, Option<i64>);

/// A token that changes whenever the task's active or shadow rules do (for caches): every
/// change adds or removes such a rule, moves one between the two, or raises a version,
/// whatever the clocks say.
pub async fn token(conn: &mut PgConnection, task: &str) -> Result<Token, sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*) + 1000000 * count(*) FILTER (WHERE state = 'shadow'), max(updated_at), sum(version)::bigint
           FROM pipeline.rules WHERE task = $1 AND state IN ('active', 'shadow')",
    )
    .bind(task)
    .fetch_one(conn)
    .await
}

pub async fn retire(pool: &PgPool, id: &str, now: DateTime<Utc>) -> Result<(), StoreError> {
    let changed = sqlx::query(
        "UPDATE pipeline.rules SET state = 'retired', retired_at = $2, updated_at = $2
          WHERE id = $1 AND state <> 'retired'",
    )
    .bind(id)
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(StoreError::NoSuchRule(id.to_string()));
    }
    Ok(())
}

#[derive(Debug, sqlx::FromRow)]
struct Listed {
    id: String,
    state: String,
    version: i32,
    scope_kind: String,
    scope_value: Option<String>,
    confidence: f64,
    applied: i32,
    shadow: i64,
    shadow_agreed: i64,
    audits: i64,
    audits_agreed: i64,
}

/// One line per rule: id, state, version, scope, confidence, times applied, and its shadow
/// trial and audit figures (of its current version).
pub async fn list(pool: &PgPool) -> Result<Vec<String>, StoreError> {
    let rows: Vec<Listed> = sqlx::query_as(
        "SELECT r.id, r.state, r.version, r.scope_kind, r.scope_value, r.confidence, r.applied,
                count(a.*) FILTER (WHERE a.kind = 'shadow') AS shadow,
                count(a.*) FILTER (WHERE a.kind = 'shadow' AND a.agreed) AS shadow_agreed,
                count(a.*) FILTER (WHERE a.kind = 'audit') AS audits,
                count(a.*) FILTER (WHERE a.kind = 'audit' AND a.agreed) AS audits_agreed
           FROM pipeline.rules r
           LEFT JOIN pipeline.rule_audits a ON a.rule_id = r.id AND a.rule_version = r.version
          GROUP BY r.id ORDER BY r.task, r.id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            format!(
                "{} {} v{} scope={}{} confidence={:.2} applied={} shadow={}/{} audits={}/{}",
                r.id,
                r.state,
                r.version,
                r.scope_kind,
                r.scope_value.map(|v| format!(":{v}")).unwrap_or_default(),
                r.confidence,
                r.applied,
                r.shadow_agreed,
                r.shadow,
                r.audits_agreed,
                r.audits,
            )
        })
        .collect())
}

/// The shadow rules ready for approval: at least `items` trial items, agreeing on at least
/// `agreement` of them.
pub async fn ready(pool: &PgPool, items: i64, agreement: f64) -> Result<Vec<String>, StoreError> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT r.id FROM pipeline.rules r
           JOIN pipeline.rule_audits a ON a.rule_id = r.id AND a.rule_version = r.version AND a.kind = 'shadow'
          WHERE r.state = 'shadow'
          GROUP BY r.id
         HAVING count(*) >= $1 AND count(*) FILTER (WHERE a.agreed)::float8 / count(*) >= $2
          ORDER BY r.id",
    )
    .bind(items)
    .bind(agreement)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// The stored rule as JSON (with its counters and provenance).
pub async fn show(pool: &PgPool, id: &str) -> Result<serde_json::Value, StoreError> {
    let row: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT to_jsonb(r) FROM pipeline.rules r WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    row.ok_or_else(|| StoreError::NoSuchRule(id.to_string()))
}

/// Records a rule event (`proposed`, `validated`, `rejected`, `approved`, `demoted`,
/// `retired`) with its detail.
pub async fn event(
    conn: &mut PgConnection,
    rule_id: &str,
    event: &str,
    detail: serde_json::Value,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO pipeline.rule_events (rule_id, event, detail, at) VALUES ($1, $2, $3, $4)")
        .bind(rule_id)
        .bind(event)
        .bind(detail)
        .bind(now)
        .execute(conn)
        .await?;
    Ok(())
}

/// Adds a rule the learner proposed, in `state` (`shadow` after validation, `retired` when
/// it failed), with its provenance.
pub async fn add_learned(
    conn: &mut PgConnection,
    rule: &Rule,
    state: &str,
    provenance: serde_json::Value,
    now: DateTime<Utc>,
) -> Result<(), StoreError> {
    let stored = StoredRule::from_rule(rule)?;
    sqlx::query(
        "INSERT INTO pipeline.rules (id, task, kind, scope_kind, scope_value, match, extract, output, confidence,
             state, provenance, version, created_at, updated_at, retired_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1, $12, $12, CASE WHEN $10 = 'retired' THEN $12 END)",
    )
    .bind(&stored.id)
    .bind(&stored.task)
    .bind(&stored.kind)
    .bind(&stored.scope_kind)
    .bind(&stored.scope_value)
    .bind(&stored.matcher)
    .bind(&stored.extract)
    .bind(&stored.output)
    .bind(stored.confidence)
    .bind(state)
    .bind(provenance)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// A rule's trial and audit figures: (shadow items, shadow agreed, audits, audits agreed),
/// counted for its current version.
pub async fn figures(conn: &mut PgConnection, id: &str) -> Result<(i64, i64, i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*) FILTER (WHERE a.kind = 'shadow'), count(*) FILTER (WHERE a.kind = 'shadow' AND a.agreed),
                count(*) FILTER (WHERE a.kind = 'audit'), count(*) FILTER (WHERE a.kind = 'audit' AND a.agreed)
           FROM pipeline.rule_audits a JOIN pipeline.rules r ON r.id = a.rule_id AND r.version = a.rule_version
          WHERE a.rule_id = $1",
    )
    .bind(id)
    .fetch_one(conn)
    .await
}

/// Moves a shadow rule to active (a person's approval), recording who. Refused unless the
/// rule is in shadow and its trial reached the bar (`items`, `agreement`), or `force`. The
/// active rule is a new version: its audits count from the approval.
pub async fn approve(
    pool: &PgPool,
    id: &str,
    by: &str,
    bar: (i64, f64),
    force: bool,
    now: DateTime<Utc>,
) -> Result<(), StoreError> {
    let mut tx = pool.begin().await?;
    let (shadow, agreed, _, _) = figures(&mut tx, id).await?;
    #[allow(clippy::cast_precision_loss)] // counts of trial items: far below 2^52
    let agreement = if shadow == 0 {
        0.0
    } else {
        agreed as f64 / shadow as f64
    };
    if !force && (shadow < bar.0 || agreement < bar.1) {
        return Err(StoreError::NotReady {
            id: id.to_string(),
            shadow,
            agreed,
        });
    }
    let changed = sqlx::query(
        "UPDATE pipeline.rules SET state = 'active', version = version + 1, approved_at = $2, updated_at = $2
          WHERE id = $1 AND state = 'shadow'",
    )
    .bind(id)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(StoreError::NoSuchRule(format!("{id} (in shadow)")));
    }
    event(
        &mut tx,
        id,
        "approved",
        serde_json::json!({"by": by, "shadow_items": shadow, "shadow_agreed": agreed, "forced": force}),
        now,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Retires a candidate or shadow rule a person rejected.
pub async fn reject(
    pool: &PgPool,
    id: &str,
    by: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), StoreError> {
    let mut tx = pool.begin().await?;
    let changed = sqlx::query(
        "UPDATE pipeline.rules SET state = 'retired', retired_at = $2, updated_at = $2
          WHERE id = $1 AND state IN ('candidate', 'shadow')",
    )
    .bind(id)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(StoreError::NoSuchRule(format!("{id} (candidate or in shadow)")));
    }
    event(
        &mut tx,
        id,
        "rejected",
        serde_json::json!({"by": by, "reason": reason}),
        now,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
