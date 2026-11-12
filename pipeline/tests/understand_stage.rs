//! The understand stage at the pipeline seam (slice 2.5): rules first, then the fallback
//! chain, which ends (until the LLM of slice 2.6) in the human review queue; answers are
//! stored as examples and used. Real items: the soak (no rules fit) and the official alerts
//! (the hand-written rules of config/rules/).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use chrono::Duration;
use common::{FakeClock, TestDb, soak_now};
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;
use observe_pipeline::replay::{ReplayRange, replay};
use observe_pipeline::stages::PassThrough;
use observe_pipeline::{Pipeline, State, review, rule_store};

const RULES: &str = "rules/understand-official-alerts.yaml";

async fn states(db: &TestDb) -> std::collections::BTreeMap<String, i64> {
    sqlx::query_as::<_, (String, i64)>("SELECT state, count(*) FROM pipeline.item_states GROUP BY state")
        .fetch_all(&db.admin)
        .await
        .unwrap()
        .into_iter()
        .collect()
}

#[tokio::test]
async fn items_no_rule_fits_wait_for_a_person_and_their_answer_takes_them_on() {
    let db = TestDb::new().await;
    db.load_inbox("soak-20261109").await;
    let clock = FakeClock::at(soak_now());
    let pipeline = Pipeline::with_config(&common::config_dir()).unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // Every canonical item is waiting for a person: nothing is published yet.
    let waiting = states(&db).await["in_review"];
    assert!(waiting > 0);
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        0
    );
    let open = review::open(&db.pipeline, "understand", 100).await.unwrap();
    assert_eq!(open.len() as i64, waiting);
    let question = open
        .iter()
        .find(|q| q.input["url"].as_str().unwrap().contains("phuong-duc-nhuan"))
        .unwrap();
    assert_eq!(question.reason, "no_rule");
    assert!(question.input["text"].as_str().unwrap().contains("Đức Nhuận"));
    assert!(question.signature.starts_with("rss.tuoitre.thoi-su|"));

    // An answer that doesn't fit the output is refused, and nothing changes.
    let bad = serde_json::json!({"category": "party", "summary": "x"});
    assert!(
        review::answer(&db.pipeline, question.id, &bad, "human:test", clock.now())
            .await
            .is_err()
    );
    assert_eq!(states(&db).await["in_review"], waiting);

    // A good answer is stored as an example and takes the item on through the stages.
    let answer = serde_json::json!({
        "category": "community",
        "summary": "Chủ tịch HĐND TP.HCM trao Huy hiệu Đảng tại phường Đức Nhuận",
        "mentions": [{"place": "phường Đức Nhuận", "role": "area", "district": ""}],
        "status": "info",
        "needs_location": false
    });
    review::answer(&db.pipeline, question.id, &answer, "human:test", clock.now())
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        1
    );
    let (category, decided_by): (String, String) =
        sqlx::query_as("SELECT category, decided_by FROM pipeline.understandings")
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(
        (category.as_str(), decided_by.as_str()),
        ("community", "human:test")
    );
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.examples WHERE decided_by = 'human:test'")
            .await,
        1
    );
    assert_eq!(
        review::open(&db.pipeline, "understand", 100).await.unwrap().len() as i64,
        waiting - 1
    );

    // A replay keeps a person's answer: it is not asked again.
    clock.advance(Duration::hours(1));
    let range = ReplayRange {
        stage: "understand",
        source_id: Some("rss.tuoitre.thoi-su"),
        since: soak_now() - Duration::days(30),
        until: None,
        reason: "understand check",
    };
    replay(&pipeline, &db.pipeline, &range, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.items_published_v0").await,
        1
    );
    assert_eq!(
        review::open(&db.pipeline, "understand", 100).await.unwrap().len() as i64,
        waiting - 1
    );
}

#[tokio::test]
async fn the_hand_written_rules_answer_their_alerts_and_the_rest_go_to_review() {
    let db = TestDb::new().await;
    db.load_inbox("alerts-20261110").await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T09:00:00Z")
            .unwrap()
            .into(),
    );
    let loaded = rule_store::load_file(&db.pipeline, &common::config_dir().join(RULES), clock.now())
        .await
        .unwrap();
    assert_eq!(loaded.added, 3);
    // The alerts are about other provinces: let them past the gate to reach understanding.
    let pipeline = Pipeline::with_config(&common::config_dir())
        .unwrap()
        .replace(Arc::new(PassThrough::new(
            "gate",
            State::Normalized,
            State::Accepted,
        )))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // 11 of the 13 fit a rule (tests/cases/understand-alerts.yaml); 2 wait for a person.
    assert_eq!(db.count("SELECT count(*) FROM pipeline.understandings").await, 11);
    assert_eq!(states(&db).await["in_review"], 2);
    let (decided_by, summary): (String, String) = sqlx::query_as(
        "SELECT u.decided_by, u.summary FROM pipeline.understandings u JOIN ingest.raw_items r ON r.id = u.raw_item_id
          WHERE r.text LIKE '%TỪ QUẢNG TRỊ ĐẾN ĐẮK LẮK'",
    )
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert_eq!(decided_by, "rule:understand.official.flood-warning@1");
    assert_eq!(summary, "Cảnh báo lũ trên các sông: Quảng Trị, Đắk Lắk");
    // Rule decisions count toward the rule, and are no examples (examples are fallback results).
    assert_eq!(
        db.count("SELECT sum(applied)::bigint FROM pipeline.rules").await,
        11
    );
    assert_eq!(db.count("SELECT count(*) FROM pipeline.examples").await, 0);
}

#[tokio::test]
async fn loading_a_rule_file_again_changes_only_what_changed_and_retired_rules_stop_acting() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let file = common::config_dir().join(RULES);
    rule_store::load_file(&db.pipeline, &file, clock.now())
        .await
        .unwrap();

    let again = rule_store::load_file(&db.pipeline, &file, clock.now())
        .await
        .unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 3));

    let edited = std::env::temp_dir().join(format!("rules-{}.yaml", std::process::id()));
    std::fs::write(
        &edited,
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("confidence: 0.9\n", "confidence: 0.92\n"),
    )
    .unwrap();
    let changed = rule_store::load_file(&db.pipeline, &edited, clock.now())
        .await
        .unwrap();
    assert_eq!((changed.added, changed.updated, changed.unchanged), (0, 1, 2));
    let version: i32 = sqlx::query_scalar(
        "SELECT version FROM pipeline.rules WHERE id = 'understand.official.residents-alert'",
    )
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert_eq!(version, 2);

    rule_store::retire(&db.pipeline, "understand.official.residents-alert", clock.now())
        .await
        .unwrap();
    let active = rule_store::active(&db.pipeline, "understand").await.unwrap();
    assert_eq!(active.len(), 2);
    assert!(
        rule_store::retire(&db.pipeline, "no.such.rule", clock.now())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_copy_of_an_item_waiting_for_a_person_is_still_a_copy() {
    // The TP HCM – Cần Thơ expressway article and its republished copy, through every real
    // stage: the original waits in review (no rule fits), and its copy must not join it.
    let db = TestDb::new().await;
    db.load_inbox("duplicates-20261111").await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T08:00:00Z")
            .unwrap()
            .into(),
    );
    let pipeline = Pipeline::with_config(&common::config_dir()).unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let state_of = |url: &'static str| {
        let pool = db.admin.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT s.state FROM pipeline.item_states s JOIN ingest.raw_items r ON r.id = s.raw_item_id
                  WHERE r.url LIKE '%' || $1",
            )
            .bind(url)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        state_of("cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-trong-20-ngay-5142724.html").await,
        "in_review"
    );
    assert_eq!(
        state_of("cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-20-ngay-5142724.html").await,
        "duplicate"
    );
}

#[tokio::test]
async fn a_question_is_withdrawn_when_a_rule_decides_the_item_after_all() {
    let db = TestDb::new().await;
    db.load_inbox("alerts-20261110").await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T09:00:00Z")
            .unwrap()
            .into(),
    );
    let pipeline = Pipeline::with_config(&common::config_dir())
        .unwrap()
        .replace(Arc::new(PassThrough::new(
            "gate",
            State::Normalized,
            State::Accepted,
        )))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    // No rules yet: all 13 alerts wait for a person.
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(
        review::open(&db.pipeline, "understand", 100).await.unwrap().len(),
        13
    );

    // The rules arrive, and a replay lets them decide.
    rule_store::load_file(&db.pipeline, &common::config_dir().join(RULES), clock.now())
        .await
        .unwrap();
    clock.advance(Duration::hours(1));
    let all = ReplayRange {
        stage: "understand",
        source_id: None,
        since: clock.now() - Duration::days(30),
        until: None,
        reason: "rules loaded",
    };
    replay(&pipeline, &db.pipeline, &all, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // Only the 2 no rule fits are still asked; the others' questions are withdrawn.
    assert_eq!(
        review::open(&db.pipeline, "understand", 100).await.unwrap().len(),
        2
    );
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.review_queue WHERE withdrawn_at IS NOT NULL")
            .await,
        11
    );
}

#[tokio::test]
async fn a_rule_exactly_at_the_threshold_acts_after_a_trip_through_the_store() {
    let db = TestDb::new().await;
    db.load_inbox("alerts-20261110").await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T09:00:00Z")
            .unwrap()
            .into(),
    );
    // engine.yaml's understand threshold is 0.8: put a rule exactly there.
    let at_threshold = std::env::temp_dir().join(format!("rules-at-threshold-{}.yaml", std::process::id()));
    std::fs::write(
        &at_threshold,
        std::fs::read_to_string(common::config_dir().join(RULES))
            .unwrap()
            .replace("confidence: 0.95\n", "confidence: 0.8\n"),
    )
    .unwrap();
    rule_store::load_file(&db.pipeline, &at_threshold, clock.now())
        .await
        .unwrap();
    let pipeline = Pipeline::with_config(&common::config_dir())
        .unwrap()
        .replace(Arc::new(PassThrough::new(
            "gate",
            State::Normalized,
            State::Accepted,
        )))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(db.count("SELECT count(*) FROM pipeline.understandings").await, 11);
}

#[tokio::test]
async fn an_answer_needs_a_named_author() {
    let db = TestDb::new().await;
    db.load_inbox("alerts-20261110").await;
    let clock = FakeClock::at(
        chrono::DateTime::parse_from_rfc3339("2026-11-11T09:00:00Z")
            .unwrap()
            .into(),
    );
    let pipeline = Pipeline::with_config(&common::config_dir())
        .unwrap()
        .replace(Arc::new(PassThrough::new(
            "gate",
            State::Normalized,
            State::Accepted,
        )))
        .unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let question = &review::open(&db.pipeline, "understand", 1).await.unwrap()[0];
    let answer = serde_json::json!({"category": "weather", "summary": "Cảnh báo", "mentions": [], "status": "ongoing", "needs_location": false});

    for nameless in ["", " ", "human:", "human: "] {
        assert!(
            review::answer(&db.pipeline, question.id, &answer, nameless, clock.now())
                .await
                .is_err(),
            "{nameless:?}"
        );
    }
}
