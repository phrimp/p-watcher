//! The normalize stage at the pipeline seam (slice 2.2): soak inbox rows in; normalized
//! items, item states and versions out. The field-by-field cases are in normalizer.rs.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::Duration;
use common::{FakeClock, TestDb, soak_now};
use observe_pipeline::Pipeline;
use observe_pipeline::intake::intake;
use observe_pipeline::replay::{ReplayRange, replay};

const SOAK_ROWS: i64 = 59;
const DUC_NHUAN: &str = "https://tuoitre.vn/chu-tich-hdnd-tphcm-vo-van-minh-trao-huy-hieu-dang-tai-phuong-duc-nhuan-100261109115503285.htm";

fn pipeline() -> Pipeline {
    common::pipeline_without_understanding(&common::config_dir())
}

async fn normalized_of(db: &TestDb, external_id: &str) -> (String, serde_json::Value, Vec<String>, String) {
    sqlx::query_as(
        "SELECT n.expanded_text, n.admin_names, n.flags, n.stage_version
           FROM pipeline.normalized_items n JOIN ingest.raw_items r ON r.id = n.raw_item_id
          WHERE r.external_id = $1",
    )
    .bind(external_id)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

#[tokio::test]
async fn every_soak_item_is_normalized_once_with_the_stage_version_recorded() {
    let db = TestDb::new().await;
    db.load_inbox("soak-20261109").await;
    let clock = FakeClock::at(soak_now());
    let pipeline = pipeline();
    intake(&db.pipeline, &clock).await.unwrap();

    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.normalized_items").await,
        SOAK_ROWS
    );
    // Every item is normalized; the gate then lets only some through to the view.
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        db.count("SELECT count(*) FROM pipeline.quality_verdicts WHERE accepted")
            .await
    );
    let version = pipeline.stage("normalize").unwrap().version().to_string();
    assert!(version.starts_with("normalize-2+config-"), "{version}");
    let recorded = db
        .count(&format!(
            "SELECT count(*) FROM pipeline.item_states s JOIN pipeline.normalized_items n USING (raw_item_id)
              WHERE s.stage_versions->>'normalize' = '{version}' AND n.stage_version = '{version}'"
        ))
        .await;
    assert_eq!(recorded, SOAK_ROWS);

    // Tuổi Trẻ, 9 Nov: "Chủ tịch HĐND TP.HCM Võ Văn Minh trao Huy hiệu Đảng tại phường Đức Nhuận".
    let (expanded, admin, flags, _) = normalized_of(&db, DUC_NHUAN).await;
    assert!(
        expanded.starts_with(
            "Chủ tịch Hội đồng nhân dân Thành phố Hồ Chí Minh Võ Văn Minh trao Huy hiệu Đảng tại phường Đức Nhuận"
        ),
        "{expanded}"
    );
    // Đức Nhuận: a new ward formed from old phường 4, 5 and 9 of Quận Phú Nhuận.
    assert_eq!(admin[0]["phrase"], "phường đức nhuận");
    assert_eq!(admin[0]["new"][0]["code"], "27043");
    assert_eq!(admin[0]["old"], serde_json::json!([]));
    assert!(flags.is_empty(), "{flags:?}");
}

#[tokio::test]
async fn a_replay_from_normalize_overwrites_the_output_instead_of_adding_to_it() {
    let db = TestDb::new().await;
    db.load_inbox("soak-20261109").await;
    let clock = FakeClock::at(soak_now());
    let pipeline = pipeline();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    clock.advance(Duration::hours(1));

    let range = ReplayRange {
        stage: "normalize",
        source_id: Some("rss.tuoitre.thoi-su"),
        since: soak_now() - Duration::days(30),
        until: None,
        reason: "normalizer settings changed",
        selection: None,
    };
    let reset = replay(&pipeline, &db.pipeline, &range, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(reset, 20);
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.normalized_items").await,
        SOAK_ROWS
    );
    let renormalized = db
        .count(&format!(
            "SELECT count(*) FROM pipeline.normalized_items WHERE normalized_at = '{}'",
            clock.now_rfc3339()
        ))
        .await;
    assert_eq!(renormalized, 20);
}
