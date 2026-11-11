//! Per-source figures (`observe-pipeline metrics`, pipeline spec story 25): what share of
//! each source's items the gate accepted, and why the rest were quarantined, over the last
//! days (Ho Chi Minh City days), from `pipeline.source_quality_daily`.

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
}

/// The figures for the `days` days up to and including today.
pub async fn source_figures(pool: &PgPool, days: i32) -> Result<Vec<SourceFigures>, sqlx::Error> {
    sqlx::query_as(
        "SELECT source_id, sum(items)::bigint AS items, sum(accepted)::bigint AS accepted,
                sum(ad)::bigint AS ad, sum(spam)::bigint AS spam, sum(out_of_scope)::bigint AS out_of_scope,
                sum(stale)::bigint AS stale, sum(future_time)::bigint AS future_time,
                sum(too_short)::bigint AS too_short, sum(empty)::bigint AS empty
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
    out
}
