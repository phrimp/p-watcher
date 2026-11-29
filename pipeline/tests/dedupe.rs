//! The duplicate detector (slice 2.4). Its similarity measure on real pairs from the soak
//! (corpus/inbox/duplicates-20261111.jsonl), and the dedupe stage at the pipeline seam.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use chrono::Duration;
use common::{FakeClock, TestDb};
use observe_pipeline::dedupe::Deduper;
use observe_pipeline::intake::intake;
use observe_pipeline::normalize::{Input, Normalizer};
use observe_pipeline::replay::{ReplayRange, replay};
use observe_pipeline::stages::PassThrough;
use observe_pipeline::{Pipeline, State};

const FIXTURE: &str = "duplicates-20261111";

fn rows() -> Vec<serde_json::Value> {
    let path = common::corpus_dir()
        .join("inbox")
        .join(format!("{FIXTURE}.jsonl"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The fixture row whose URL ends with `suffix`.
fn row(suffix: &str) -> serde_json::Value {
    rows()
        .into_iter()
        .find(|r| r["url"].as_str().unwrap().ends_with(suffix))
        .unwrap()
}

fn similarity(a: &str, b: &str) -> f64 {
    let normalizer = Normalizer::from_file(&common::config_dir().join("normalizer.yaml")).unwrap();
    let deduper = Deduper::from_file(&common::config_dir().join("dedupe.yaml")).unwrap();
    let folded = |r: &serde_json::Value| {
        normalizer
            .normalize(&Input {
                title: r["title"].as_str(),
                text: r["text"].as_str(),
                published_at: None,
                fetched_at: chrono::Utc::now(),
            })
            .folded_text
    };
    let (a, b) = (
        deduper.fingerprint(&folded(&row(a))),
        deduper.fingerprint(&folded(&row(b))),
    );
    a.similarity(&b)
}

#[test]
fn a_republished_article_is_a_copy() {
    // VnExpress article 5142724 under two slugs, an hour apart.
    let s = similarity(
        "cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-trong-20-ngay-5142724.html",
        "cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-20-ngay-5142724.html",
    );
    assert!(s >= 0.7, "{s}");
}

#[test]
fn posts_sharing_boilerplate_are_not_copies() {
    // Two VTV24 quizzes: same contest rules, different questions.
    let s = similarity(
        "pfbid02MSUAwgAyrQa1tMkfjuwC5NkmDDvQwEEfCHxzLTLuNbnhVYud53V3u2TCmu2NRBZPl",
        "pfbid0jYAGSeHGUG6F1v2LwuxmW8aVBuuq2D8b5VqKt5qMtLirBLpoCe3TyGgbq1e347i9l",
    );
    assert!(s < 0.7, "{s}");
}

#[test]
fn another_outlets_report_of_the_same_story_is_not_a_copy() {
    // Tuổi Trẻ and Thanh Niên on Trần Quốc Bình's appointment, each in its own words.
    let s = similarity(
        "giu-chuc-pho-bi-thu-tinh-uy-hung-yen-100261109205331397.htm",
        "giu-chuc-pho-bi-thu-tinh-uy-hung-yen-185261109200001162.htm",
    );
    assert!(s < 0.7, "{s}");
}

async fn link_of(db: &TestDb, url_suffix: &str) -> (String, Option<String>) {
    sqlx::query_as(
        "SELECT s.state, c.url
           FROM pipeline.item_states s
           JOIN ingest.raw_items r ON r.id = s.raw_item_id
           LEFT JOIN pipeline.duplicate_links d ON d.raw_item_id = s.raw_item_id
           LEFT JOIN ingest.raw_items c ON c.id = d.canonical_raw_item_id
          WHERE r.url LIKE '%' || $1",
    )
    .bind(url_suffix)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

/// The real stages through dedupe, with the gate let through: most of these stories are
/// outside the city, and the gate would stop them before the stage under test.
fn pipeline_without_gate() -> Pipeline {
    common::pipeline_without_understanding(&common::config_dir())
        .replace(Arc::new(PassThrough::new(
            "gate",
            State::Normalized,
            State::Accepted,
        )))
        .unwrap()
}

const COPIES: [(&str, &str); 4] = [
    (
        "sap-mo-cau-tren-tuyen-giao-thong-huyet-mach-o-thanh-hoa-5142319.html",
        "sap-mo-cau-tren-tuyen-duong-huyet-mach-o-thanh-hoa-5142319.html",
    ),
    (
        "cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-trong-20-ngay-5142724.html",
        "cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-20-ngay-5142724.html",
    ),
    (
        "hang-chuc-oto-dau-tren-cau-vuot-o-nha-trang-tranh-lu-5143129.html",
        "oto-xep-hang-dai-tren-cau-vuot-o-nha-trang-tranh-lu-5143129.html",
    ),
    (
        "hien-truong-vu-chay-2-cua-hang-o-hue-loat-xe-may-dien-nam-tro-khung-185261111094841456.htm",
        "hien-truong-vu-chay-2-cua-hang-o-hue-loat-xe-may-nam-tro-khung-185261111094841456.htm",
    ),
];

async fn run(db: &TestDb, pipeline: &Pipeline, clock: &FakeClock) {
    intake(&db.pipeline, clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
}

#[tokio::test]
async fn each_republished_article_is_linked_to_its_first_copy_and_goes_no_further() {
    let db = TestDb::new().await;
    assert_eq!(db.load_inbox(FIXTURE).await, 14);
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T08:00:00Z")
            .unwrap()
            .into(),
    );
    let pipeline = pipeline_without_gate();
    run(&db, &pipeline, &clock).await;

    for (first, copy) in COPIES {
        assert_eq!(link_of(&db, first).await, ("published".into(), None), "{first}");
        let (state, canonical) = link_of(&db, copy).await;
        assert_eq!(state, "duplicate", "{copy}");
        assert!(canonical.unwrap().ends_with(first), "{copy}");
    }
    // Everything else is its own story: 10 canonical items reach the view, no copy does.
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.item_states WHERE state = 'duplicate'")
            .await,
        4
    );
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        10
    );

    // A replay from dedupe gives the same links, without adding any.
    clock.advance(Duration::hours(1));
    let all = ReplayRange {
        stage: "dedupe",
        source_id: None,
        since: clock.now_minus(Duration::days(30)),
        until: None,
        reason: "dedupe settings check",
        selection: None,
    };
    replay(&pipeline, &db.pipeline, &all, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(db.count("SELECT count(*) FROM pipeline.duplicate_links").await, 4);
    for (first, copy) in COPIES {
        assert!(link_of(&db, copy).await.1.unwrap().ends_with(first));
    }
}

#[tokio::test]
async fn with_the_real_gate_the_city_copy_is_caught() {
    let db = TestDb::new().await;
    db.load_inbox(FIXTURE).await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T08:00:00Z")
            .unwrap()
            .into(),
    );
    run(
        &db,
        &common::pipeline_without_understanding(&common::config_dir()),
        &clock,
    )
    .await;

    let (first, copy) = COPIES[1]; // the TP HCM – Cần Thơ expressway
    assert_eq!(link_of(&db, first).await.0, "published");
    assert!(link_of(&db, copy).await.1.unwrap().ends_with(first));
}

#[tokio::test]
async fn a_copy_seen_after_the_window_is_a_story_of_its_own() {
    let db = TestDb::new().await;
    db.load_inbox(FIXTURE).await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T08:00:00Z")
            .unwrap()
            .into(),
    );
    let pipeline = pipeline_without_gate();
    run(&db, &pipeline, &clock).await;

    // The expressway article again (first seen 2026-11-10 02:50) as new posts: two days
    // later it is a copy; five days later, a story of its own.
    db.insert_raw_item(&repost(
        COPIES[1].0,
        "within-5142724.html",
        "2026-11-12T03:00:00Z",
    ))
    .await;
    db.insert_raw_item(&repost(COPIES[1].0, "after-5142724.html", "2026-11-15T03:00:00Z"))
        .await;
    clock.advance(Duration::days(5));
    run(&db, &pipeline, &clock).await;

    assert!(
        link_of(&db, "within-5142724.html")
            .await
            .1
            .unwrap()
            .ends_with(COPIES[1].0)
    );
    assert_eq!(
        link_of(&db, "after-5142724.html").await,
        ("published".into(), None)
    );
}

/// The fixture row ending with `suffix`, as another post at `url_end`, first seen `at`.
fn repost(suffix: &str, url_end: &str, at: &str) -> serde_json::Value {
    let mut again = row(suffix);
    again["external_id"] = serde_json::json!(format!("https://vnexpress.net/{url_end}"));
    again["url"] = again["external_id"].clone();
    again["first_seen_at"] = serde_json::json!(at);
    again
}

#[tokio::test]
async fn an_original_processed_after_its_copy_is_never_its_copy() {
    // Ingest committed the later copy first (or the original waited out a retry): the copy
    // is processed first and becomes canonical. The original must not become its copy.
    let db = TestDb::new().await;
    let (first, copy) = COPIES[1];
    db.insert_raw_item(&row(copy)).await;
    db.insert_raw_item(&row(first)).await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T08:00:00Z")
            .unwrap()
            .into(),
    );
    run(&db, &pipeline_without_gate(), &clock).await;

    assert_eq!(link_of(&db, first).await, ("published".into(), None));
}

#[tokio::test]
async fn a_quarantined_original_attracts_no_copies() {
    let db = TestDb::new().await;
    let (first, _) = COPIES[1];
    db.insert_raw_item(&row(first)).await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T08:00:00Z")
            .unwrap()
            .into(),
    );
    let pipeline = pipeline_without_gate();
    run(&db, &pipeline, &clock).await;
    // A replay from the gate with stricter rules quarantines the original.
    sqlx::query(
        "UPDATE pipeline.item_states SET state = 'quarantined'
          WHERE raw_item_id = (SELECT id FROM ingest.raw_items WHERE url LIKE '%' || $1)",
    )
    .bind(first)
    .execute(&db.admin)
    .await
    .unwrap();

    db.insert_raw_item(&repost(first, "later-5142724.html", "2026-11-11T07:30:00Z"))
        .await;
    run(&db, &pipeline, &clock).await;

    assert_eq!(
        link_of(&db, "later-5142724.html").await,
        ("published".into(), None)
    );
}
