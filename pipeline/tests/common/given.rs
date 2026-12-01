//! Real corpus items given an understanding and resolved places, run through the pipeline
//! from normalizing (the stages in between let through): the assemble and read model
//! tests' setup.
#![allow(dead_code)]

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use observe_pipeline::Pipeline;
use observe_pipeline::State;
use observe_pipeline::stages::PassThrough;

use super::{Canned, FakeClaude, FakeClock, TestDb, config_with_llm, message};

/// A place an item names: (place id, role, outcome).
pub type Placed<'a> = (Option<&'a str>, &'a str, &'a str);

/// A real inbox row (by its fixture, under corpus/ or the local corpus, and the end of its
/// URL) with the understanding and the resolved mentions the test gives it.
pub struct Given<'a> {
    pub fixture: &'a str,
    pub local: bool,
    pub url: &'a str,
    pub category: &'a str,
    pub status: &'a str,
    pub mentions: &'a [Placed<'a>],
    /// The understanding's summary; by default "Tóm tắt tin <url>".
    pub summary: Option<&'a str>,
    /// Store the category exactly as given, even an old bare id (as a pipeline built before
    /// the groups would); by default an old bare id is stored as its news category.
    pub as_given: bool,
}

impl<'a> Given<'a> {
    pub fn public(
        fixture: &'a str,
        url: &'a str,
        category: &'a str,
        mentions: &'a [Placed<'a>],
    ) -> Given<'a> {
        Given {
            fixture,
            local: false,
            url,
            category,
            status: "ongoing",
            mentions,
            summary: None,
            as_given: false,
        }
    }
}

pub const GOLDEN: &str = "golden-items";
pub const SOAK: &str = "soak-20261109";
pub const ALERTS: &str = "alerts-20261110";

/// The An Phú interchange and a point on Lương Định Của 200 m from it.
pub const AN_PHU: &[Placed] = &[(Some("places:an-phu"), "site", "place")];
pub const LUONG_DINH_CUA: &[Placed] = &[(Some("places:luong-dinh-cua"), "site", "place")];
pub const HIEP_BINH: &[Placed] = &[(Some("places:kha-van-can"), "site", "place")];
pub const NO_PLACE: &[Placed] = &[];
pub const ECCO: &[Placed] = &[(None, "reference", "unresolved")];

/// The fb.cauduongvietnam posts about the An Phú interchange (2026-11-03), oldest first.
pub const AN_PHU_POSTS: [&str; 8] = [
    "1608492911290148",
    "1608568254615947",
    "1608652571274182",
    "1608766797929426",
    "1608824941256945",
    "1608921427913963",
    "1608975244575248",
    "1609019194570853",
];

pub fn row(given: &Given) -> serde_json::Value {
    let dir = if given.local {
        super::corpus_local_dir().unwrap()
    } else {
        super::corpus_dir()
    };
    let path = dir.join("inbox").join(format!("{}.jsonl", given.fixture));
    let text = std::fs::read_to_string(&path).unwrap();
    let mut row: serde_json::Value = text
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|row| row["url"].as_str().unwrap().ends_with(given.url) || row["external_id"] == given.url)
        .unwrap_or_else(|| panic!("{} not in {}", given.url, path.display()));
    // Golden rows carry no storage fields: as ingestion would have stored them.
    if row.get("content_hash").is_none() {
        row["content_hash"] = serde_json::json!(format!("test-{}", given.url));
        row["version"] = serde_json::json!(1);
        row["first_seen_at"] = row["fetched_at"].clone();
    }
    row
}

/// The places the tests' mentions resolve to.
pub async fn places(db: &TestDb) {
    for (id, lon, lat, name) in [
        ("places:an-phu", 106.7468, 10.7932, "Nút giao An Phú"),
        ("places:luong-dinh-cua", 106.7468, 10.7914, "Đường Lương Định Của"),
        ("places:kha-van-can", 106.7270, 10.8470, "Đường Kha Vạn Cân"),
    ] {
        sqlx::query(
            "INSERT INTO pipeline.places (id, kind, geom, name, created_at, updated_at)
             VALUES ($1, 'point', ST_SetSRID(ST_MakePoint($2, $3), 4326)::geography, $4, now(), now())
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(lon)
        .bind(lat)
        .bind(name)
        .execute(&db.admin)
        .await
        .unwrap();
    }
}

/// Takes the items in (in the order given), gives them their understanding and mentions,
/// and runs the pipeline with the stages before assembling let through (the normalizer
/// real). Their ids, in order.
pub async fn assemble(db: &TestDb, clock: &FakeClock, pipeline: &Pipeline, items: &[Given<'_>]) -> Vec<i64> {
    let rows: Vec<serde_json::Value> = items.iter().map(row).collect();
    assemble_rows(db, clock, pipeline, items, &rows).await
}

/// The item's row as ingestion stores a later version of it: its title and text edited
/// (the headline gains "TP.HCM: "), first seen `version` hours after the first.
pub fn edition(given: &Given, version: i64) -> serde_json::Value {
    let mut row = row(given);
    let first: DateTime<Utc> = serde_json::from_value(row["first_seen_at"].clone()).unwrap();
    let title = row["title"].as_str().unwrap_or_default().to_string();
    let text = row["text"].as_str().unwrap_or_default().to_string();
    row["title"] = serde_json::json!(format!("TP.HCM: {title}"));
    row["text"] = serde_json::json!(format!("{text} (cập nhật)"));
    row["version"] = serde_json::json!(version);
    row["content_hash"] = serde_json::json!(format!("test-{}-v{version}", given.url));
    row["first_seen_at"] = serde_json::json!(first + Duration::hours(version));
    row
}

/// [`assemble`] with the inbox rows given (`rows[i]` is `items[i]`'s, as [`edition`] makes).
pub async fn assemble_rows(
    db: &TestDb,
    clock: &FakeClock,
    pipeline: &Pipeline,
    items: &[Given<'_>],
    rows: &[serde_json::Value],
) -> Vec<i64> {
    places(db).await;
    let mut ids = Vec::new();
    for row in rows {
        let id = db.insert_raw_item(row).await;
        ids.push(id);
    }
    // Corpus rows were first seen long before the test clock: a later call's would fall
    // before the previous intake. Every intake here takes the whole inbox, as a first does.
    sqlx::query("DELETE FROM pipeline.intake")
        .execute(&db.admin)
        .await
        .unwrap();
    observe_pipeline::intake::intake(&db.pipeline, clock)
        .await
        .unwrap();
    for (id, given) in ids.iter().zip(items) {
        let mentions: Vec<serde_json::Value> = given
            .mentions
            .iter()
            .enumerate()
            .map(|(i, (_, role, _))| serde_json::json!({"place": format!("nơi {i}"), "role": role, "district": ""}))
            .collect();
        sqlx::query(
            "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
                 decided_by, confidence, signature, stage_version, understood_at)
             VALUES ($1, $2, $3, $4, $5, false, 'human:test', 1, 'sig', 'test', $6)",
        )
        .bind(id)
        // As the understand stage stores it: an old bare id as its news category.
        .bind(if given.as_given {
            given.category.to_string()
        } else {
            observe_pipeline::categories::from_legacy(given.category)
        })
        .bind(given.summary.map_or_else(|| format!("Tóm tắt tin {}", given.url), str::to_string))
        .bind(serde_json::Value::Array(mentions))
        .bind(given.status)
        .bind(clock.now_minus(Duration::zero()))
        .execute(&db.admin)
        .await
        .unwrap();
        for (ordinal, (place_id, role, outcome)) in given.mentions.iter().enumerate() {
            sqlx::query(
                "INSERT INTO pipeline.mentions (raw_item_id, ordinal, place_text, role, outcome, place_id, decided_by,
                     stage_version, resolved_at)
                 VALUES ($1, $2, 'nơi', $3, $4, $5, 'test', 'test', now())",
            )
            .bind(id)
            .bind(i32::try_from(ordinal).unwrap())
            .bind(role)
            .bind(outcome)
            .bind(place_id)
            .execute(&db.admin)
            .await
            .unwrap();
        }
    }
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    ids
}

/// The configured pipeline with the stages between normalizing and assembling let through.
pub fn pipeline(config: &std::path::Path) -> Pipeline {
    let mut pipeline = Pipeline::with_config(config).unwrap();
    for (name, from, to) in [
        ("gate", State::Normalized, State::Accepted),
        ("dedupe", State::Accepted, State::Canonical),
        ("understand", State::Canonical, State::Understood),
        ("resolve", State::Understood, State::Resolved),
    ] {
        pipeline = pipeline
            .replace(Arc::new(PassThrough::new(name, from, to)))
            .unwrap();
    }
    pipeline
}

/// A stand-in Claude answering every same-story question with `answer`.
pub async fn claude_says(answer: &'static str) -> FakeClaude {
    FakeClaude::serve(Arc::new(move |_| {
        let text = serde_json::json!({"answer": answer, "confidence": 0.9}).to_string();
        Canned::ok(message("claude-opus-5-5", &text, "end_turn"))
    }))
    .await
}

pub fn config_with_same_story(name: &str, claude_url: &str) -> std::path::PathBuf {
    let dir = config_with_llm(name, claude_url, 5.0, 0);
    let mut llm = std::fs::read_to_string(dir.join("llm.yaml")).unwrap();
    llm.push_str(
        "  same_story: {model: claude-opus-5-5, effort: low, max_tokens: 1000, prompt: '1', confidence_threshold: 0.7}\n",
    );
    std::fs::write(dir.join("llm.yaml"), llm).unwrap();
    dir
}

/// Each item's story (None: in none), in the order of `ids`.
pub async fn stories_of(db: &TestDb, ids: &[i64]) -> Vec<Option<i64>> {
    let mut out = Vec::new();
    for id in ids {
        let story: Option<i64> =
            sqlx::query_scalar("SELECT story_id FROM pipeline.story_items WHERE raw_item_id = $1")
                .bind(id)
                .fetch_one(&db.admin)
                .await
                .unwrap();
        out.push(story);
    }
    out
}

#[derive(Debug, sqlx::FromRow)]
pub struct Story {
    pub state: String,
    pub items: i32,
    pub sources: i32,
    pub official: bool,
    pub placed: bool,
    pub last_seen: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

pub async fn story(db: &TestDb, id: i64) -> Story {
    sqlx::query_as(
        "SELECT state, items, sources, official, placed, last_seen, expires_at FROM pipeline.stories WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

pub async fn joined_by(db: &TestDb, id: i64) -> String {
    sqlx::query_scalar("SELECT joined_by FROM pipeline.story_items WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

pub async fn item_state(db: &TestDb, id: i64) -> String {
    sqlx::query_scalar("SELECT state FROM pipeline.item_states WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

pub fn soak_clock() -> FakeClock {
    FakeClock::at(super::soak_now())
}
