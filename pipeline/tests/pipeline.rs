//! The pipeline seam (docs/specs/pipeline.md, Testing Decisions, seam 1), slice 2.1:
//! inbox rows in; item states and the published (stub) view out. Inbox rows are real:
//! the stage-1 soak's public rows (`corpus/inbox/soak-20261109.jsonl`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use chrono::Duration;
use common::{FakeClock, TestDb, soak_now};
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;
use observe_pipeline::replay::{ReplayRange, replay};
use observe_pipeline::{Done, Item, Pipeline, Stage, StageError, State};

const SOAK: &str = "soak-20261109";
const SOAK_ROWS: i64 = 59;
const STAGES: [&str; 7] = [
    "normalize",
    "gate",
    "dedupe",
    "understand",
    "resolve",
    "assemble",
    "publish",
];

#[tokio::test]
async fn soak_items_flow_from_the_inbox_to_the_published_view() {
    let db = TestDb::new().await;
    assert_eq!(db.load_inbox(SOAK).await as i64, SOAK_ROWS);
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton();

    assert_eq!(intake(&db.pipeline, &clock).await.unwrap(), SOAK_ROWS as u64);
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // Every inbox version, published once (the operators' view of what went through).
    let published: Vec<(i64, serde_json::Value)> =
        sqlx::query_as("SELECT raw_item_id, stage_versions FROM pipeline.items_published_v0")
            .fetch_all(&db.pipeline)
            .await
            .unwrap();
    assert_eq!(published.len() as i64, SOAK_ROWS);
    // Lineage: each item records the version of every stage that handled it.
    for (_, versions) in &published {
        for stage in STAGES {
            assert_eq!(versions[stage], "stub-1", "{stage} missing in {versions}");
        }
    }
}

#[tokio::test]
async fn each_inbox_version_is_picked_up_exactly_once() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // Ingestion stores a new version of a soak item (its text changed).
    let mut row: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(common::corpus_dir().join("inbox").join(format!("{SOAK}.jsonl")))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    row["text"] = serde_json::json!("Cập nhật: nội dung đã thay đổi");
    row["content_hash"] = serde_json::json!("changed-text");
    row["version"] = serde_json::json!(99);
    row["first_seen_at"] = serde_json::json!(soak_now().to_rfc3339());
    let new_version = db.insert_raw_item(&row).await;
    clock.advance(Duration::minutes(1));

    assert_eq!(intake(&db.pipeline, &clock).await.unwrap(), 1);
    assert_eq!(intake(&db.pipeline, &clock).await.unwrap(), 0);
    let summary = pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // Only the new version went through the stages again.
    assert_eq!(summary.advanced, STAGES.len() as u64);
    let published = db.count("SELECT count(*) FROM pipeline.items_published_v0").await;
    assert_eq!(published, SOAK_ROWS + 1);
    let state: String = sqlx::query_scalar("SELECT state FROM pipeline.item_states WHERE raw_item_id = $1")
        .bind(new_version)
        .fetch_one(&db.admin)
        .await
        .unwrap();
    assert_eq!(state, "published");
}

/// A soak row as ingestion would store a new version of it, first seen at `first_seen_at`.
fn new_version_of_a_soak_row(first_seen_at: chrono::DateTime<chrono::Utc>, n: i64) -> serde_json::Value {
    let text =
        std::fs::read_to_string(common::corpus_dir().join("inbox").join(format!("{SOAK}.jsonl"))).unwrap();
    let mut row: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    row["text"] = serde_json::json!(format!("Cập nhật lần {n}"));
    row["content_hash"] = serde_json::json!(format!("changed-{n}"));
    row["version"] = serde_json::json!(100 + n);
    row["first_seen_at"] = serde_json::json!(first_seen_at.to_rfc3339());
    row
}

#[tokio::test]
async fn the_first_intake_takes_the_whole_inbox_and_later_ones_catch_up_after_an_outage() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    // Started long after the soak: the first intake still takes every row.
    let clock = FakeClock::at(soak_now() + Duration::days(30));
    assert_eq!(intake(&db.pipeline, &clock).await.unwrap(), SOAK_ROWS as u64);

    // The pipeline is down for ten days while ingestion goes on.
    let during_outage = clock.now() + Duration::days(1);
    db.insert_raw_item(&new_version_of_a_soak_row(during_outage, 1))
        .await;
    clock.advance(Duration::days(10));

    assert_eq!(intake(&db.pipeline, &clock).await.unwrap(), 1);
}

#[tokio::test]
async fn a_row_whose_ingest_committed_after_an_intake_is_still_taken_in() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let clock = FakeClock::at(soak_now());
    intake(&db.pipeline, &clock).await.unwrap();

    // An ingest transaction that started before that intake commits only now.
    db.insert_raw_item(&new_version_of_a_soak_row(soak_now() - Duration::minutes(20), 2))
        .await;
    clock.advance(Duration::seconds(5));

    assert_eq!(intake(&db.pipeline, &clock).await.unwrap(), 1);
}

/// The skeleton's normalize stage, except it fails (or panics) for one item.
struct BrokenFor {
    raw_item_id: i64,
    panics: bool,
}

#[async_trait::async_trait]
impl Stage for BrokenFor {
    fn name(&self) -> &str {
        "normalize"
    }
    fn version(&self) -> String {
        "broken-1".into()
    }
    fn input(&self) -> State {
        State::New
    }
    fn outputs(&self) -> &[State] {
        &[State::Normalized]
    }
    async fn process(&self, conn: &mut sqlx::PgConnection, item: &Item) -> Result<Done, StageError> {
        // A write the runner must roll back when the stage fails.
        sqlx::query(
            "UPDATE pipeline.item_states SET stage_versions = '{\"half\": \"done\"}' WHERE raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .execute(&mut *conn)
        .await?;
        if item.raw_item_id == self.raw_item_id {
            if self.panics {
                panic!("index out of bounds in a bad post");
            }
            return Err(StageError::new("cannot read this post"));
        }
        Ok(Done::new(State::Normalized, "broken-1"))
    }
}

async fn item_state(
    db: &TestDb,
    raw_item_id: i64,
) -> (String, i32, Option<String>, Option<String>, serde_json::Value) {
    sqlx::query_as(
        "SELECT state, attempts, last_error, dead_stage, stage_versions FROM pipeline.item_states
          WHERE raw_item_id = $1",
    )
    .bind(raw_item_id)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

async fn some_soak_item(db: &TestDb) -> i64 {
    sqlx::query_scalar("SELECT min(id) FROM ingest.raw_items WHERE source_id = 'fb.thongtinchinhphu'")
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_failing_item_fails_alone_and_is_dead_after_three_attempts() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let bad = some_soak_item(&db).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton()
        .replace(Arc::new(BrokenFor {
            raw_item_id: bad,
            panics: false,
        }))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();

    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // Everyone else went through; the bad item waits for its retry, its half-done write undone.
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        SOAK_ROWS - 1
    );
    let (state, attempts, error, dead_stage, versions) = item_state(&db, bad).await;
    assert_eq!((state.as_str(), attempts, dead_stage), ("new", 1, None));
    assert_eq!(error.as_deref(), Some("normalize: cannot read this post"));
    assert_eq!(versions, serde_json::json!({}));

    // Not retried before its retry time.
    clock.advance(Duration::seconds(30));
    let early = pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!((early.advanced, early.failed), (0, 0));

    // Second and third attempts, each once its backoff has passed.
    // The third failure is the last: the item is dead rather than waiting again.
    for (expected_attempts, failed, dead) in [(2, 1, 0), (3, 0, 1)] {
        clock.advance(Duration::hours(1));
        let run = pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
        assert_eq!((run.failed, run.dead), (failed, dead));
        assert_eq!(item_state(&db, bad).await.1, expected_attempts);
    }

    let (state, _, error, dead_stage, _) = item_state(&db, bad).await;
    assert_eq!(
        (state.as_str(), dead_stage.as_deref()),
        ("dead", Some("normalize"))
    );
    assert_eq!(error.as_deref(), Some("normalize: cannot read this post"));
    clock.advance(Duration::days(1));
    let after = pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!((after.advanced, after.failed), (0, 0));
}

#[tokio::test]
async fn a_stage_that_panics_fails_only_that_item() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let bad = some_soak_item(&db).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton()
        .replace(Arc::new(BrokenFor {
            raw_item_id: bad,
            panics: true,
        }))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();

    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        SOAK_ROWS - 1
    );
    let (state, attempts, error, _, _) = item_state(&db, bad).await;
    assert_eq!((state.as_str(), attempts), ("new", 1));
    assert_eq!(
        error.as_deref(),
        Some("normalize: panicked: index out of bounds in a bad post")
    );
}

/// A skeleton stage that counts how often it processed each item, and yields while it
/// holds an item so that parallel workers really overlap.
struct Counting {
    inner: Arc<dyn Stage>,
    seen: Arc<std::sync::Mutex<std::collections::HashMap<(String, i64), u32>>>,
}

#[async_trait::async_trait]
impl Stage for Counting {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn version(&self) -> String {
        self.inner.version()
    }
    fn input(&self) -> State {
        self.inner.input()
    }
    fn outputs(&self) -> &[State] {
        self.inner.outputs()
    }
    async fn process(&self, conn: &mut sqlx::PgConnection, item: &Item) -> Result<Done, StageError> {
        *self
            .seen
            .lock()
            .unwrap()
            .entry((self.name().to_string(), item.raw_item_id))
            .or_insert(0) += 1;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        self.inner.process(conn, item).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_workers_never_process_the_same_item_twice() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let clock = FakeClock::at(soak_now());
    intake(&db.pipeline, &clock).await.unwrap();
    let seen = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut pipeline = Pipeline::skeleton();
    for stage in Pipeline::skeleton().stages() {
        pipeline = pipeline
            .replace(Arc::new(Counting {
                inner: stage.clone(),
                seen: seen.clone(),
            }))
            .unwrap();
    }

    let (a, b, c) = tokio::join!(
        pipeline.run_until_idle(&db.pipeline, &clock),
        pipeline.run_until_idle(&db.pipeline, &clock),
        pipeline.run_until_idle(&db.pipeline, &clock),
    );

    let total = a.unwrap().advanced + b.unwrap().advanced + c.unwrap().advanced;
    assert_eq!(total, SOAK_ROWS as u64 * STAGES.len() as u64);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len() as i64, SOAK_ROWS * STAGES.len() as i64);
    assert!(
        seen.values().all(|&n| n == 1),
        "some item was processed twice by a stage"
    );
}

fn soak_hour(hour: u32) -> chrono::DateTime<chrono::Utc> {
    use chrono::TimeZone;
    chrono::Utc.with_ymd_and_hms(2026, 11, 9, hour, 0, 0).unwrap()
}

async fn states_of(db: &TestDb, source_id: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT s.state FROM pipeline.item_states s JOIN ingest.raw_items r ON r.id = s.raw_item_id
          WHERE r.source_id = $1 ORDER BY r.id",
    )
    .bind(source_id)
    .fetch_all(&db.admin)
    .await
    .unwrap()
}

#[tokio::test]
async fn replay_resets_a_source_and_time_range_to_a_stages_input_state() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    clock.advance(Duration::hours(1));

    // Tuổi Trẻ's rows first seen 09:00–12:00 on the 9th: 12 of its 20 soak rows.
    let range = ReplayRange {
        stage: "understand",
        source_id: Some("rss.tuoitre.thoi-su"),
        since: soak_hour(9),
        until: Some(soak_hour(12)),
        reason: "understand prompt changed",
        selection: None,
    };
    assert_eq!(replay(&pipeline, &db.pipeline, &range, &clock).await.unwrap(), 12);

    // Reset items no longer claim versions of the stages they will go through again.
    let versions: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT stage_versions FROM pipeline.item_states WHERE state = 'canonical'")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(versions.len(), 12);
    let kept = serde_json::json!({"normalize": "stub-1", "gate": "stub-1", "dedupe": "stub-1"});
    assert!(versions.iter().all(|v| *v == kept), "{versions:?}");

    let tuoitre = states_of(&db, "rss.tuoitre.thoi-su").await;
    assert_eq!(tuoitre.iter().filter(|s| *s == "canonical").count(), 12);
    assert_eq!(tuoitre.iter().filter(|s| *s == "published").count(), 8);
    assert!(
        states_of(&db, "rss.vnexpress.thoi-su")
            .await
            .iter()
            .all(|s| s == "published")
    );
    let logged: (String, Option<String>, String, i64) =
        sqlx::query_as("SELECT stage, source_id, reason, items FROM pipeline.replays")
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(
        logged,
        (
            "understand".into(),
            Some("rss.tuoitre.thoi-su".into()),
            "understand prompt changed".into(),
            12
        )
    );

    // Running again takes them through understanding and the stages after it, nothing else.
    let rerun = pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(rerun.advanced, 12 * 4);
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        SOAK_ROWS
    );
}

#[tokio::test]
async fn replay_revives_dead_items_only_from_the_stage_that_gave_up_or_earlier() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let bad = some_soak_item(&db).await;
    let clock = FakeClock::at(soak_now());
    let broken = Pipeline::skeleton()
        .replace(Arc::new(BrokenFor {
            raw_item_id: bad,
            panics: false,
        }))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    for _ in 0..3 {
        broken.run_until_idle(&db.pipeline, &clock).await.unwrap();
        clock.advance(Duration::hours(1));
    }
    assert_eq!(item_state(&db, bad).await.0, "dead");
    let fixed = Pipeline::skeleton();
    let all_day = |stage| ReplayRange {
        stage,
        source_id: Some("fb.thongtinchinhphu"),
        since: soak_hour(0),
        until: None,
        reason: "normalizer fixed",
        selection: None,
    };

    // It died in normalize, before understanding: an understand replay leaves it dead.
    replay(&fixed, &db.pipeline, &all_day("understand"), &clock)
        .await
        .unwrap();
    assert_eq!(item_state(&db, bad).await.0, "dead");

    replay(&fixed, &db.pipeline, &all_day("normalize"), &clock)
        .await
        .unwrap();
    let (state, attempts, error, dead_stage, _) = item_state(&db, bad).await;
    assert_eq!(
        (state.as_str(), attempts, error, dead_stage),
        ("new", 0, None, None)
    );
    fixed.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(item_state(&db, bad).await.0, "published");
}

#[tokio::test]
async fn replay_refuses_an_unknown_stage_or_an_empty_reason() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton();
    let mut range = ReplayRange {
        stage: "translate",
        source_id: None,
        since: soak_hour(0),
        until: None,
        reason: "why not",
        selection: None,
    };
    assert!(replay(&pipeline, &db.pipeline, &range, &clock).await.is_err());
    range.stage = "gate";
    range.reason = " ";
    assert!(replay(&pipeline, &db.pipeline, &range, &clock).await.is_err());
    assert_eq!(db.count("SELECT count(*) FROM pipeline.replays").await, 0);
}

/// A normalize stage that kills its own database connection for one item (the test pools
/// log in as the superuser, so it can drop its role and terminate its own backend).
struct KillsConnectionFor(i64);

#[async_trait::async_trait]
impl Stage for KillsConnectionFor {
    fn name(&self) -> &str {
        "normalize"
    }
    fn version(&self) -> String {
        "broken-2".into()
    }
    fn input(&self) -> State {
        State::New
    }
    fn outputs(&self) -> &[State] {
        &[State::Normalized]
    }
    async fn process(&self, conn: &mut sqlx::PgConnection, item: &Item) -> Result<Done, StageError> {
        if item.raw_item_id == self.0 {
            sqlx::query("RESET ROLE").execute(&mut *conn).await?;
            // Fails: the server ends this very connection.
            sqlx::query("SELECT pg_terminate_backend(pg_backend_pid())")
                .execute(&mut *conn)
                .await?;
        }
        Ok(Done::new(State::Normalized, "broken-2"))
    }
}

#[tokio::test]
async fn a_stage_that_breaks_its_connection_still_has_the_attempt_counted() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let bad = some_soak_item(&db).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton()
        .replace(Arc::new(KillsConnectionFor(bad)))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();

    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        SOAK_ROWS - 1
    );
    let (state, attempts, error, _, _) = item_state(&db, bad).await;
    assert_eq!((state.as_str(), attempts), ("new", 1));
    assert!(error.unwrap().contains("broke the database connection"));
}

/// A normalize stage whose outside service is always down for one item.
struct AlwaysDownFor(i64);

#[async_trait::async_trait]
impl Stage for AlwaysDownFor {
    fn name(&self) -> &str {
        "normalize"
    }
    fn version(&self) -> String {
        "down-1".into()
    }
    fn input(&self) -> State {
        State::New
    }
    fn outputs(&self) -> &[State] {
        &[State::Normalized]
    }
    async fn process(&self, _conn: &mut sqlx::PgConnection, item: &Item) -> Result<Done, StageError> {
        if item.raw_item_id == self.0 {
            return Err(StageError::transient("the service timed out"));
        }
        Ok(Done::new(State::Normalized, "down-1"))
    }
}

#[tokio::test]
async fn an_outside_service_that_never_answers_for_an_item_ends_it_after_the_transient_limit() {
    let db = TestDb::new().await;
    db.load_inbox(SOAK).await;
    let bad = some_soak_item(&db).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::skeleton()
        .replace(Arc::new(AlwaysDownFor(bad)))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();

    // Each failure leaves the attempts alone; the transient count grows.
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let (state, attempts, _, _, _) = item_state(&db, bad).await;
    assert_eq!((state.as_str(), attempts), ("new", 0));
    for _ in 1..observe_pipeline::runner::MAX_TRANSIENT_FAILURES {
        clock.advance(Duration::hours(1));
        pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    }
    let (state, _, error, dead_stage, _) = item_state(&db, bad).await;
    assert_eq!(
        (state.as_str(), dead_stage.as_deref()),
        ("dead", Some("normalize"))
    );
    assert!(error.unwrap().contains("timed out"));
}
