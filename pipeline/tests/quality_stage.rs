//! The gate stage at the pipeline seam (slice 2.3): soak inbox rows in; verdicts, item
//! states, the published view and per-source daily figures out; settings reloaded while
//! running, and quarantined items released by a replay.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};

use chrono::Duration;
use common::{FakeClock, TestDb, soak_now};
use observe_pipeline::Pipeline;
use observe_pipeline::intake::intake;
use observe_pipeline::replay::{ReplayRange, replay};

const SOAK_ROWS: i64 = 59;
// Tuổi Trẻ, 9 Nov: "... trao Huy hiệu Đảng tại phường Đức Nhuận" (TP.HCM): accepted.
const DUC_NHUAN: &str = "https://tuoitre.vn/chu-tich-hdnd-tphcm-vo-van-minh-trao-huy-hieu-dang-tai-phuong-duc-nhuan-100261109115503285.htm";
// VTV24, 9 Nov: evacuations in "phường Quy Nhơn, tỉnh Gia Lai": out of the city.
const GIA_LAI: &str = "1479351674400699";

async fn verdict_of(db: &TestDb, external_id: &str) -> (String, bool, Vec<String>, String) {
    sqlx::query_as(
        "SELECT s.state, q.accepted, q.reasons, q.stage_version
           FROM pipeline.quality_verdicts q
           JOIN pipeline.item_states s USING (raw_item_id)
           JOIN ingest.raw_items r ON r.id = q.raw_item_id
          WHERE r.external_id = $1",
    )
    .bind(external_id)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

fn scratch_config(name: &str) -> PathBuf {
    common::scratch_config(&format!("quality-stage-{name}"))
}

async fn soak_through(db: &TestDb, config: &Path, clock: &FakeClock) -> Pipeline {
    db.load_inbox("soak-20261109").await;
    let pipeline = common::pipeline_without_understanding(config);
    intake(&db.pipeline, clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    pipeline
}

#[tokio::test]
async fn every_soak_item_gets_a_verdict_and_only_accepted_ones_go_on() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    soak_through(&db, &common::config_dir(), &clock).await;

    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.quality_verdicts").await,
        SOAK_ROWS
    );
    let (state, accepted, reasons, _) = verdict_of(&db, DUC_NHUAN).await;
    assert_eq!((state.as_str(), accepted, reasons), ("published", true, vec![]));
    let (state, accepted, reasons, _) = verdict_of(&db, GIA_LAI).await;
    assert_eq!(
        (state.as_str(), accepted, reasons),
        ("quarantined", false, vec!["out_of_scope".to_string()])
    );

    // Quarantined items are kept, and only accepted ones reach the published view.
    let quarantined = db
        .count("SELECT count(*) FROM pipeline.item_states WHERE state = 'quarantined'")
        .await;
    let accepted = db
        .count("SELECT count(*) FROM pipeline.quality_verdicts WHERE accepted")
        .await;
    assert!(quarantined > 0 && accepted > 0);
    assert_eq!(quarantined + accepted, SOAK_ROWS);
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        accepted
    );

    // Per-source daily figures add up to the verdicts.
    let (items, ok, out): (i64, i64, i64) = sqlx::query_as(
        "SELECT sum(items)::bigint, sum(accepted)::bigint, sum(out_of_scope)::bigint FROM pipeline.source_quality_daily",
    )
    .fetch_one(&db.pipeline)
    .await
    .unwrap();
    assert_eq!((items, ok), (SOAK_ROWS, accepted));
    assert!(out >= 1);

    // Items sent back before the gate by a replay drop out of the figures until gated again.
    let back = ReplayRange {
        stage: "normalize",
        source_id: Some("rss.tuoitre.thoi-su"),
        since: soak_now() - Duration::days(30),
        until: None,
        reason: "renormalize",
        selection: None,
    };
    let reset = replay(
        &common::pipeline_without_understanding(&common::config_dir()),
        &db.pipeline,
        &back,
        &clock,
    )
    .await
    .unwrap() as i64;
    let counted = db
        .count("SELECT sum(items)::bigint FROM pipeline.source_quality_daily")
        .await;
    assert_eq!(counted, SOAK_ROWS - reset);
}

#[tokio::test]
async fn a_settings_change_is_picked_up_while_running_and_a_replay_releases_items() {
    let db = TestDb::new().await;
    let config = scratch_config("reload");
    let clock = FakeClock::at(soak_now());
    let pipeline = soak_through(&db, &config, &clock).await;
    let (_, _, _, before) = verdict_of(&db, GIA_LAI).await;

    // An operator adds a scope hint; the running pipeline picks it up within a minute.
    let quality = config.join("quality.yaml");
    let text = std::fs::read_to_string(&quality).unwrap();
    std::fs::write(
        &quality,
        text.replace("scope_hints:\n", "scope_hints:\n  - '\\bgia lai\\b'\n"),
    )
    .unwrap();
    clock.advance(Duration::minutes(2));
    let release = ReplayRange {
        stage: "gate",
        source_id: Some("fb.tintucvtv24"),
        since: soak_now() - Duration::days(30),
        until: None,
        reason: "scope hint added",
        selection: None,
    };
    replay(&pipeline, &db.pipeline, &release, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let (state, accepted, _, after) = verdict_of(&db, GIA_LAI).await;
    assert_eq!((state.as_str(), accepted), ("published", true));
    assert_ne!(before, after);

    // An invalid edit is refused: the last valid settings stay in force.
    std::fs::write(&quality, "version: 1\nmin_words: [").unwrap();
    clock.advance(Duration::minutes(2));
    replay(&pipeline, &db.pipeline, &release, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let (state, _, _, still) = verdict_of(&db, GIA_LAI).await;
    assert_eq!((state.as_str(), still), ("published", after));
}

/// A real VTV24 soak post (`GIA_LAI`) with its text replaced by a job lure of the kind seen
/// on pages and Threads: format text, with a reserved number (+84 9000 000xx) and an
/// invented handle and link.
async fn insert_job_lure(db: &TestDb) -> i64 {
    let path = common::corpus_dir().join("inbox").join("soak-20261109.jsonl");
    let mut row: serde_json::Value = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|r| r["external_id"] == GIA_LAI)
        .unwrap();
    row["external_id"] = serde_json::json!("job-lure");
    row["url"] = serde_json::json!("https://www.facebook.com/tintucvtv24/posts/job-lure");
    row["content_hash"] = serde_json::json!("job-lure");
    row["text"] = serde_json::json!(
        "Tuyển cộng tác viên việc nhẹ lương cao ở Thành phố Hồ Chí Minh, làm tại nhà. \
         Liên hệ Zalo 0900 000 005 hoặc Telegram @ViecNheHCM, chi tiết tại https://bit.ly/ctv-hcm"
    );
    db.insert_raw_item(&row).await
}

async fn private_contacts(db: &TestDb) -> Vec<(i64, Option<i32>, String, String, String)> {
    let admin = db.as_role("admin_reader").await;
    sqlx::query_as(
        "SELECT raw_item_id, person, kind, value, source FROM private.item_contacts ORDER BY kind, value",
    )
    .fetch_all(&admin)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_spam_item_is_flagged_with_its_contacts_kept_privately_and_goes_no_further() {
    let db = TestDb::new().await;
    let config = scratch_config("flagged");
    let clock = FakeClock::at(soak_now());
    db.load_inbox("soak-20261109").await;
    let lure = insert_job_lure(&db).await;
    // The whole configured pipeline (no LLM: understanding asks a person).
    let pipeline = Pipeline::with_config(&config).unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let (state, accepted, reasons, _) = verdict_of(&db, "job-lure").await;
    assert_eq!((state.as_str(), accepted, reasons), ("flagged", true, vec![]));
    // Its category is filed where understandings are, decided by the gate's pattern.
    let (category, decided_by): (String, String) =
        sqlx::query_as("SELECT category, decided_by FROM pipeline.understandings WHERE raw_item_id = $1")
            .bind(lure)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(category, "flagged/scam");
    assert!(decided_by.starts_with("gate:easy_money@gate-2+"), "{decided_by}");

    // Its contacts, real values, read as the admin role; nobody's, from the gate's regexes.
    let gate = |kind: &str, value: &str| {
        (
            lure,
            None,
            kind.to_string(),
            value.to_string(),
            "gate_regex".to_string(),
        )
    };
    assert_eq!(
        private_contacts(&db).await,
        [
            gate("phone", "+84900000005"),
            gate("telegram", "viecnhehcm"),
            gate("url", "https://bit.ly/ctv-hcm"),
            gate("zalo", "+84900000005"),
        ]
    );
    assert_eq!(db.count("SELECT count(*) FROM private.item_people").await, 0);

    // It went no further: no duplicate check, no question for a person, nothing published,
    // no context asked; no view shows it.
    for (what, sql) in [
        (
            "fingerprint",
            "SELECT count(*) FROM pipeline.dedupe_fingerprints WHERE raw_item_id = $1",
        ),
        (
            "question",
            "SELECT count(*) FROM pipeline.review_queue WHERE raw_item_id = $1",
        ),
        (
            "published",
            "SELECT count(*) FROM pipeline.published_items WHERE raw_item_id = $1",
        ),
        (
            "story",
            "SELECT count(*) FROM pipeline.story_items WHERE raw_item_id = $1",
        ),
        (
            "context",
            "SELECT count(*) FROM pipeline.context_targets WHERE raw_item_id = $1",
        ),
        (
            "view",
            "SELECT count(*) FROM pipeline.items_published_v0 WHERE raw_item_id = $1",
        ),
    ] {
        let n: i64 = sqlx::query_scalar(sql)
            .bind(lure)
            .fetch_one(&db.admin)
            .await
            .unwrap();
        assert_eq!(n, 0, "{what}");
    }
    let shown: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM read.live_stories_v1 WHERE summary LIKE '%việc nhẹ%' OR summary LIKE '%0900%'",
    )
    .fetch_one(&db.reader)
    .await
    .unwrap();
    assert_eq!(shown, 0);

    // The figures count it as settled by a spam pattern, not as accepted.
    let (items, ok, spam): (i64, i64, i64) = sqlx::query_as(
        "SELECT sum(items)::bigint, sum(accepted)::bigint, sum(spam)::bigint
           FROM pipeline.source_quality_daily WHERE source_id = 'fb.tintucvtv24'",
    )
    .fetch_one(&db.admin)
    .await
    .unwrap();
    let accepted_here = db
        .count(
            "SELECT count(*) FROM pipeline.quality_verdicts q JOIN ingest.raw_items r ON r.id = q.raw_item_id
              WHERE r.source_id = 'fb.tintucvtv24' AND q.accepted AND q.category IS NULL",
        )
        .await;
    assert_eq!((ok, spam), (accepted_here, 1));
    assert!(items > ok + spam);
}

#[tokio::test]
async fn an_item_no_longer_flagged_after_a_replay_loses_its_gate_category_and_contacts() {
    let db = TestDb::new().await;
    let config = scratch_config("unflagged");
    let clock = FakeClock::at(soak_now());
    let lure = insert_job_lure(&db).await;
    let pipeline = common::pipeline_without_understanding(&config);
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(private_contacts(&db).await.len(), 4);

    // An operator drops the pattern; replayed from the gate, the lure is an ad again.
    let quality = config.join("quality.yaml");
    let text = std::fs::read_to_string(&quality).unwrap();
    std::fs::write(
        &quality,
        text.replace("viec nhe luong cao", "viec nhe luong cao tai nha ngay"),
    )
    .unwrap();
    clock.advance(Duration::minutes(2));
    let release = ReplayRange {
        stage: "gate",
        source_id: None,
        since: soak_now() - Duration::days(30),
        until: None,
        reason: "pattern narrowed",
        selection: None,
    };
    replay(&pipeline, &db.pipeline, &release, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let (state, accepted, reasons, _) = verdict_of(&db, "job-lure").await;
    assert_eq!(
        (state.as_str(), accepted, reasons),
        ("quarantined", false, vec!["ad".to_string()])
    );
    assert!(private_contacts(&db).await.is_empty());
    let understood: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pipeline.understandings WHERE raw_item_id = $1")
            .bind(lure)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(understood, 0);
}

const CAN_THO_FIRST: &str = "giao-thong-trong-20-ngay-5142724.html";
const CAN_THO_COPY: &str = "giao-thong-20-ngay-5142724.html";

/// VnExpress's article 5142724 under its two slugs (the copy an hour later), understood as
/// news by hand and run through the duplicate detector, assembler and publisher; then a
/// spam pattern matching both is added. Their ids: (first, copy).
async fn can_tho_pair(db: &TestDb, config: &Path, clock: &FakeClock) -> (Pipeline, i64, i64) {
    let path = common::corpus_dir()
        .join("inbox")
        .join("duplicates-20261111.jsonl");
    let rows: Vec<serde_json::Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect();
    let mut ids = Vec::new();
    for suffix in [CAN_THO_FIRST, CAN_THO_COPY] {
        let row = rows
            .iter()
            .find(|r| r["url"].as_str().unwrap().ends_with(&format!("-{suffix}")))
            .unwrap();
        ids.push(db.insert_raw_item(row).await);
    }
    intake(&db.pipeline, clock).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
             decided_by, confidence, signature, stage_version, understood_at)
         SELECT unnest($1::bigint[]), 'news/traffic', 'Cao tốc đi Cần Thơ điều chỉnh giao thông', '[]', 'ongoing',
                false, 'human:test', 1, 'sig', 'test', now()",
    )
    .bind(&ids)
    .execute(&db.admin)
    .await
    .unwrap();
    let mut pipeline = Pipeline::with_config(config).unwrap();
    for (name, from, to) in [
        (
            "understand",
            observe_pipeline::State::Canonical,
            observe_pipeline::State::Understood,
        ),
        (
            "resolve",
            observe_pipeline::State::Understood,
            observe_pipeline::State::Resolved,
        ),
    ] {
        pipeline = pipeline
            .replace(std::sync::Arc::new(observe_pipeline::stages::PassThrough::new(
                name, from, to,
            )))
            .unwrap();
    }
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    let quality = config.join("quality.yaml");
    let text = std::fs::read_to_string(&quality).unwrap();
    std::fs::write(
        &quality,
        text.replace(
            "spam:\n",
            "spam:\n  - name: test_lure\n    pattern: '\\blap dam cau\\b'\n    category: flagged/spam\n",
        ),
    )
    .unwrap();
    clock.advance(Duration::minutes(2));
    (pipeline, ids[0], ids[1])
}

async fn state_and_spread(db: &TestDb, id: i64) -> (String, Option<i32>) {
    sqlx::query_as(
        "SELECT s.state, st.spread FROM pipeline.item_states s
           LEFT JOIN pipeline.story_items si ON si.raw_item_id = s.raw_item_id
           LEFT JOIN pipeline.stories st ON st.id = si.story_id
          WHERE s.raw_item_id = $1",
    )
    .bind(id)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

/// Sends one item back to the gate, as a replay of it alone would.
async fn regate(db: &TestDb, id: i64) {
    sqlx::query("UPDATE pipeline.item_states SET state = 'normalized' WHERE raw_item_id = $1")
        .bind(id)
        .execute(&db.admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_copy_flagged_on_a_replay_no_longer_counts_as_spread() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let (pipeline, first, copy) = can_tho_pair(&db, &scratch_config("flag-copy"), &clock).await;
    assert_eq!(state_and_spread(&db, first).await, ("published".into(), Some(1)));
    assert_eq!(state_and_spread(&db, copy).await.0, "duplicate");

    regate(&db, copy).await;
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(state_and_spread(&db, copy).await.0, "flagged");
    assert_eq!(state_and_spread(&db, first).await, ("published".into(), Some(0)));
    assert_eq!(db.count("SELECT count(*) FROM pipeline.duplicate_links").await, 0);
}

#[tokio::test]
async fn an_original_flagged_on_a_replay_sends_its_copies_back_to_the_duplicate_detector() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let (pipeline, first, copy) = can_tho_pair(&db, &scratch_config("flag-original"), &clock).await;

    regate(&db, first).await;
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // The copy is an item of its own now, published in its own story.
    assert_eq!(state_and_spread(&db, first).await, ("flagged".into(), None));
    assert_eq!(state_and_spread(&db, copy).await, ("published".into(), Some(0)));
    assert_eq!(db.count("SELECT count(*) FROM pipeline.duplicate_links").await, 0);
    let logged = db
        .count("SELECT count(*) FROM pipeline.replays WHERE stage = 'dedupe' AND items = 1")
        .await;
    assert_eq!(logged, 1);
}
