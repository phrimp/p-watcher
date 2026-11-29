//! Per-source figures (`observe-pipeline metrics`, pipeline spec story 25): what share of
//! each source's items the gate accepted, what share spam patterns settled (`spam`: flagged
//! items, and items an older gate quarantined as spam), and why the rest were quarantined,
//! over the last days (Ho Chi Minh City days), from `pipeline.source_quality_daily`; and
//! (docs/specs/categories.md, "Metrics and backfill") what share of the items given a group
//! (understood, or flagged by the gate; not copies, not items still waiting) went to each
//! group: what each source brings.

use sqlx::PgPool;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SourceFigures {
    pub source_id: String,
    pub items: i64,
    pub accepted: i64,
    pub ad: i64,
    pub spam: i64,
    pub out_of_scope: i64,
    pub stale: i64,
    pub future_time: i64,
    pub too_short: i64,
    pub empty: i64,
    /// Items given a group, per group.
    pub news: i64,
    pub whats_on: i64,
    pub classified: i64,
    pub flagged: i64,
}

/// The figures for the `days` days up to and including today.
pub async fn source_figures(pool: &PgPool, days: i32) -> Result<Vec<SourceFigures>, sqlx::Error> {
    sqlx::query_as(
        "SELECT source_id, sum(items)::bigint AS items, sum(accepted)::bigint AS accepted,
                sum(ad)::bigint AS ad, sum(spam)::bigint AS spam, sum(out_of_scope)::bigint AS out_of_scope,
                sum(stale)::bigint AS stale, sum(future_time)::bigint AS future_time,
                sum(too_short)::bigint AS too_short, sum(empty)::bigint AS empty,
                sum(news)::bigint AS news, sum(whats_on)::bigint AS whats_on,
                sum(classified)::bigint AS classified, sum(flagged)::bigint AS flagged
           FROM pipeline.source_quality_daily
          WHERE day > (now() AT TIME ZONE 'Asia/Ho_Chi_Minh')::date - $1
          GROUP BY source_id
          ORDER BY source_id",
    )
    .bind(days)
    .fetch_all(pool)
    .await
}

/// A plain-text table: counts and the share of items for each reason.
pub fn render(figures: &[SourceFigures], days: i32) -> String {
    let pct = |part: i64, whole: i64| {
        if whole == 0 {
            0.0
        } else {
            100.0 * part as f64 / whole as f64
        }
    };
    let mut out = format!(
        "quality gate, last {days} days (share of items)\n{:<24} {:>6} {:>9} {:>6} {:>6} {:>8} {:>6} {:>6} {:>6} {:>6}\n",
        "source", "items", "accepted", "ad", "spam", "outscope", "stale", "future", "short", "empty"
    );
    for f in figures {
        out.push_str(&format!(
            "{:<24} {:>6} {:>8.0}% {:>5.0}% {:>5.0}% {:>7.0}% {:>5.0}% {:>5.0}% {:>5.0}% {:>5.0}%\n",
            f.source_id,
            f.items,
            pct(f.accepted, f.items),
            pct(f.ad, f.items),
            pct(f.spam, f.items),
            pct(f.out_of_scope, f.items),
            pct(f.stale, f.items),
            pct(f.future_time, f.items),
            pct(f.too_short, f.items),
            pct(f.empty, f.items),
        ));
    }
    out.push_str(&format!(
        "groups, last {days} days (share of the items given a group)\n{:<24} {:>8} {:>6} {:>8} {:>10} {:>7}\n",
        "source", "grouped", "news", "whats_on", "classified", "flagged"
    ));
    for f in figures {
        let grouped = f.news + f.whats_on + f.classified + f.flagged;
        out.push_str(&format!(
            "{:<24} {:>8} {:>5.0}% {:>7.0}% {:>9.0}% {:>6.0}%\n",
            f.source_id,
            grouped,
            pct(f.news, grouped),
            pct(f.whats_on, grouped),
            pct(f.classified, grouped),
            pct(f.flagged, grouped),
        ));
    }
    out
}

/// The LLM's calls of one day (Ho Chi Minh City day), task and model.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LlmUsage {
    pub day: chrono::NaiveDate,
    pub task: String,
    pub model: String,
    pub calls: i64,
    pub ok: i64,
    /// unsure, invalid, refused or error
    pub other: i64,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
}

/// `pipeline.llm_calls` summed over the last `days` days.
pub async fn llm_usage(pool: &PgPool, days: i32) -> Result<Vec<LlmUsage>, sqlx::Error> {
    sqlx::query_as(
        "SELECT (called_at AT TIME ZONE 'Asia/Ho_Chi_Minh')::date AS day, task, model,
                count(*) AS calls, count(*) FILTER (WHERE outcome = 'ok') AS ok,
                count(*) FILTER (WHERE outcome <> 'ok') AS other,
                coalesce(sum(input_tokens), 0)::bigint AS input_tokens,
                coalesce(sum(cache_read_tokens), 0)::bigint AS cache_read_tokens,
                coalesce(sum(output_tokens), 0)::bigint AS output_tokens,
                coalesce(sum(cost_usd), 0) AS cost_usd
           FROM pipeline.llm_calls
          WHERE called_at > now() - make_interval(days => $1)
          GROUP BY 1, 2, 3 ORDER BY 1, 2, 3",
    )
    .bind(days)
    .fetch_all(pool)
    .await
}

pub fn render_llm_usage(rows: &[LlmUsage]) -> String {
    let mut out = format!(
        "{:<10}  {:<10}  {:<20} {:>5} {:>4} {:>5} {:>8} {:>10} {:>7} {:>9}\n",
        "day", "task", "model", "calls", "ok", "other", "input", "cache_read", "output", "cost_usd"
    );
    for r in rows {
        out.push_str(&format!(
            "{:<10}  {:<10}  {:<20} {:>5} {:>4} {:>5} {:>8} {:>10} {:>7} {:>9.4}\n",
            r.day,
            r.task,
            r.model,
            r.calls,
            r.ok,
            r.other,
            r.input_tokens,
            r.cache_read_tokens,
            r.output_tokens,
            r.cost_usd
        ));
    }
    out
}
