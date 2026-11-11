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

/// A copy of the repo's config folder that a test may edit.
fn scratch_config(name: &str) -> PathBuf {
    let from = common::config_dir();
    let dir = std::env::temp_dir().join(format!("quality-stage-{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("admin-units")).unwrap();
    for file in [
        "normalizer.yaml",
        "quality.yaml",
        "dedupe.yaml",
        "engine.yaml",
        "sources.yaml",
        "admin-units/hcmc-2025.tsv",
    ] {
        std::fs::copy(from.join(file), dir.join(file)).unwrap();
    }
    dir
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
        db.count("SELECT count(*) FROM read.pipeline_items_v0").await,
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
