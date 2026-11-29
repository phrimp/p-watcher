//! Signals (pipeline spec, "Signals"; slice 2.10): heat per grid cell from the placed
//! mentions of recent items, the hot areas, and `hot_until` for the sources linked to them,
//! the only thing the pipeline writes back to ingestion's source state.
//!
//! A tick, at time `now`:
//! 1. **Heat** of each cell: for every news item whose time (published, else fetched) is within
//!    the window before `now`, each of its placed mentions with a counted role adds
//!    1 / (the item's number of such mentions) to the cell holding the mention's place (an
//!    area counts at its centre). One post naming five places adds 1 in all, not 5.
//! 2. **Qualifying** cells: heat ≥ `hot.heat`, or ≥ `hot.heat_with_sources` from at least
//!    `hot.sources` distinct sources.
//! 3. **Hot** cells: the hottest `max_hot` among the qualifying cells and the cells still
//!    cooling (hot within the last `cooling_minutes`). A qualifying hot cell is hot until
//!    `now + cooling`; a cooling one keeps its end; a cell pushed out of the hottest is
//!    hot no longer.
//! 4. **Write-back:** each source that produced an item placed in a hot cell within
//!    `link_days` gets `hot_until` = the latest end among its hot cells (ingestion polls it
//!    at its hot interval until then).
//!
//! Ticks are serialized across workers (a transaction lock); each runs in one transaction.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::config::{ConfigFileError, decode_yaml};
use crate::understanding::ROLES;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HotThreshold {
    pub heat: f64,
    pub heat_with_sources: f64,
    pub sources: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SignalSettings {
    version: u32,
    pub interval_seconds: u64,
    pub cell_degrees: f64,
    pub window_minutes: u32,
    pub roles: Vec<String>,
    pub hot: HotThreshold,
    pub max_hot: u32,
    pub cooling_minutes: u32,
    pub link_days: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum SignalsConfigError {
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

impl SignalSettings {
    pub fn from_file(path: &Path) -> Result<SignalSettings, SignalsConfigError> {
        let bytes = std::fs::read(path).map_err(|source| SignalsConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let settings: SignalSettings = decode_yaml(path, bytes)?;
        let invalid = |problem: &str| SignalsConfigError::Invalid {
            path: path.to_path_buf(),
            problem: problem.to_string(),
        };
        if settings.version != 1 {
            return Err(invalid("version must be 1"));
        }
        if settings.interval_seconds == 0 {
            return Err(invalid("interval_seconds must be at least 1"));
        }
        if !(settings.cell_degrees.is_finite() && settings.cell_degrees > 0.0) {
            return Err(invalid("cell_degrees must be above 0"));
        }
        if settings.window_minutes == 0
            || settings.link_days == 0
            || settings.max_hot == 0
            || settings.cooling_minutes == 0
            || settings.hot.sources == 0
        {
            return Err(invalid(
                "window_minutes, link_days, max_hot, cooling_minutes and hot.sources must be at least 1",
            ));
        }
        if settings.roles.is_empty() || settings.roles.iter().any(|r| !ROLES.contains(&r.as_str())) {
            return Err(invalid(
                "roles must be mention roles (site, area, segment_start, segment_end)",
            ));
        }
        let hot = &settings.hot;
        if !(hot.heat.is_finite()
            && hot.heat > 0.0
            && hot.heat_with_sources.is_finite()
            && hot.heat_with_sources > 0.0)
        {
            return Err(invalid("hot.heat and hot.heat_with_sources must be above 0"));
        }
        Ok(settings)
    }

    fn window(&self) -> Duration {
        Duration::minutes(i64::from(self.window_minutes))
    }

    fn cooling(&self) -> Duration {
        Duration::minutes(i64::from(self.cooling_minutes))
    }

    fn link(&self) -> Duration {
        Duration::days(i64::from(self.link_days))
    }

    fn qualifies(&self, heat: f64, sources: i64) -> bool {
        heat >= self.hot.heat
            || (heat >= self.hot.heat_with_sources && sources >= i64::from(self.hot.sources))
    }
}

/// A grid cell: floor(latitude / cell degrees), floor(longitude / cell degrees).
pub type Cell = (i32, i32);

/// A cell's figures at a tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heat {
    pub heat: f64,
    pub sources: i64,
}

/// A hot area after a tick.
#[derive(Debug, Clone, PartialEq)]
pub struct HotArea {
    pub cell: Cell,
    pub heat: f64,
    pub sources: i64,
    pub hot_until: DateTime<Utc>,
}

/// What a tick found.
#[derive(Debug, Clone, Default)]
pub struct Tick {
    /// Every cell with heat in the window.
    pub heat: BTreeMap<Cell, Heat>,
    /// The hot areas, hottest first.
    pub hot: Vec<HotArea>,
    /// Sources given a `hot_until`, with it.
    pub sources: BTreeMap<String, DateTime<Utc>>,
}

/// The placed mentions of items whose time is in `(from, to]`, as (cell, source, weight).
/// Only items past resolve count: one a replay sent back (or quarantined) keeps its old
/// mention rows until it is resolved again. Only news counts (docs/specs/categories.md,
/// "Signals"): an item understood in another group (a listing, something to go to) never
/// makes an area hot, nor links its source to one. The time filter is per item, so it can
/// sit before the per-item count.
const MENTIONS: &str = "
    WITH placed AS (
        SELECT m.raw_item_id, r.source_id, p.geom,
               count(*) OVER (PARTITION BY m.raw_item_id) AS n
          FROM pipeline.mentions m
          JOIN pipeline.places p ON p.id = m.place_id
          JOIN ingest.raw_items r ON r.id = m.raw_item_id
          JOIN pipeline.item_states s ON s.raw_item_id = m.raw_item_id
         WHERE m.outcome = 'place' AND m.role = ANY($1)
           AND s.state IN ('resolved', 'assembled', 'published')
           AND NOT EXISTS (SELECT 1 FROM pipeline.understandings u
                            WHERE u.raw_item_id = m.raw_item_id
                              AND pipeline.category_group(u.category) <> 'news')
           AND coalesce(r.published_at, r.fetched_at) > $3
           AND coalesce(r.published_at, r.fetched_at) <= $4
    )
    SELECT floor(ST_Y(geom::geometry) / $2)::int AS cell_lat,
           floor(ST_X(geom::geometry) / $2)::int AS cell_lon,
           source_id, 1.0::float8 / n AS weight
      FROM placed";

/// One tick at `now` (see the module docs).
pub async fn tick(pool: &PgPool, settings: &SignalSettings, now: DateTime<Utc>) -> Result<Tick, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('pipeline.signals'))")
        .execute(&mut *tx)
        .await?;

    // 1. Heat.
    let rows: Vec<(i32, i32, String, f64)> = sqlx::query_as(MENTIONS)
        .bind(&settings.roles)
        .bind(settings.cell_degrees)
        .bind(now - settings.window())
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
    let mut sums: BTreeMap<Cell, (f64, BTreeSet<String>)> = BTreeMap::new();
    for (lat, lon, source, weight) in rows {
        let entry = sums.entry((lat, lon)).or_default();
        entry.0 += weight;
        entry.1.insert(source);
    }
    let heat: BTreeMap<Cell, Heat> = sums
        .into_iter()
        .map(|(cell, (heat, sources))| {
            // Distinct sources in one cell: a handful, far below i64::MAX.
            let sources = i64::try_from(sources.len()).unwrap_or(i64::MAX);
            (cell, Heat { heat, sources })
        })
        .collect();

    // 2–3. Qualifying and cooling cells; the hottest stay hot.
    let still_hot: Vec<(i32, i32, DateTime<Utc>)> =
        sqlx::query_as("SELECT cell_lat, cell_lon, hot_until FROM pipeline.hot_areas WHERE hot_until > $1")
            .bind(now)
            .fetch_all(&mut *tx)
            .await?;
    let cooling: HashMap<Cell, DateTime<Utc>> = still_hot
        .into_iter()
        .map(|(lat, lon, until)| ((lat, lon), until))
        .collect();
    let cold = Heat {
        heat: 0.0,
        sources: 0,
    };
    let mut candidates: Vec<(Cell, Heat, bool)> = heat
        .iter()
        .filter(|(_, h)| settings.qualifies(h.heat, h.sources))
        .map(|(cell, h)| (*cell, *h, true))
        .collect();
    for cell in cooling.keys() {
        if !candidates.iter().any(|(c, ..)| c == cell) {
            candidates.push((*cell, heat.get(cell).copied().unwrap_or(cold), false));
        }
    }
    candidates.sort_by(|a, b| b.1.heat.total_cmp(&a.1.heat).then(a.0.cmp(&b.0)));
    // A u32 fits a usize on every target we build for.
    let keep = usize::try_from(settings.max_hot).unwrap_or(usize::MAX);
    let mut hot = Vec::new();
    let mut ended: Vec<Cell> = Vec::new();
    for (i, (cell, h, qualifying)) in candidates.into_iter().enumerate() {
        if i >= keep {
            // Pushed out by hotter cells: hot no longer (and its sources' hot_until ends below).
            let done = sqlx::query(
                "UPDATE pipeline.hot_areas SET hot_until = $3, updated_at = $3
                  WHERE cell_lat = $1 AND cell_lon = $2 AND hot_until > $3",
            )
            .bind(cell.0)
            .bind(cell.1)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            if done.rows_affected() > 0 {
                ended.push(cell);
            }
            continue;
        }
        let hot_until = if qualifying {
            now + settings.cooling()
        } else {
            // Cooling: in `cooling` by construction.
            cooling.get(&cell).copied().unwrap_or(now)
        };
        if !qualifying {
            // Still hot, but only cooling: the read model shows it as such.
            sqlx::query(
                "UPDATE pipeline.hot_areas SET qualifying = false, heat = $3, sources = $4, updated_at = $5
                  WHERE cell_lat = $1 AND cell_lon = $2",
            )
            .bind(cell.0)
            .bind(cell.1)
            .bind(h.heat)
            // Distinct sources in one cell: a handful, far below i32::MAX.
            .bind(i32::try_from(h.sources).unwrap_or(i32::MAX))
            .bind(now)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO pipeline.hot_areas (cell_lat, cell_lon, cell_degrees, heat, sources, hot_since, last_hot_at,
                     hot_until, updated_at, qualifying)
                 VALUES ($1, $2, $3, $4, $5, $6, $6, $7, $6, true)
                 ON CONFLICT (cell_lat, cell_lon) DO UPDATE SET
                     cell_degrees = EXCLUDED.cell_degrees, heat = EXCLUDED.heat, sources = EXCLUDED.sources,
                     hot_since = CASE WHEN pipeline.hot_areas.hot_until > EXCLUDED.last_hot_at
                                      THEN pipeline.hot_areas.hot_since ELSE EXCLUDED.hot_since END,
                     last_hot_at = EXCLUDED.last_hot_at, hot_until = EXCLUDED.hot_until,
                     updated_at = EXCLUDED.updated_at, qualifying = true",
            )
            .bind(cell.0)
            .bind(cell.1)
            .bind(settings.cell_degrees)
            .bind(h.heat)
            // Distinct sources in one cell: a handful, far below i32::MAX.
            .bind(i32::try_from(h.sources).unwrap_or(i32::MAX))
            .bind(now)
            .bind(hot_until)
            .execute(&mut *tx)
            .await?;
        }
        hot.push(HotArea {
            cell,
            heat: h.heat,
            sources: h.sources,
            hot_until,
        });
    }

    // 4. Linked sources get hot_until: the latest end of their hot cells, or now for those
    //    linked only to cells that just ended (pushed out).
    let mut sources: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    if !hot.is_empty() || !ended.is_empty() {
        let linked: Vec<(i32, i32, String, f64)> = sqlx::query_as(MENTIONS)
            .bind(&settings.roles)
            .bind(settings.cell_degrees)
            .bind(now - settings.link())
            .bind(now)
            .fetch_all(&mut *tx)
            .await?;
        for (lat, lon, source, _) in linked {
            let until = if let Some(area) = hot.iter().find(|a| a.cell == (lat, lon)) {
                area.hot_until
            } else if ended.contains(&(lat, lon)) {
                now
            } else {
                continue;
            };
            let latest = sources.entry(source).or_insert(until);
            if until > *latest {
                *latest = until;
            }
        }
        for (source, until) in &sources {
            // The pipeline may write hot_until but not read it: it sets the value it owns.
            sqlx::query("UPDATE ingest.source_state SET hot_until = $2 WHERE source_id = $1")
                .bind(source)
                .bind(until)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(Tick { heat, hot, sources })
}
