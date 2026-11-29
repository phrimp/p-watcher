//! Seam 4 (docs/specs/pipeline.md, Testing Decisions), slice 2.13: batch replays through
//! the Message Batches API. The API is the local stand-in (common::FakeClaude) answering in
//! the Batches API's documented shape (create, retrieve, results as JSON lines keyed by
//! custom_id, in any order); no test calls the real API. The items are real soak rows.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{Duration, TimeZone, Utc};
use common::{
    Canned, FakeClaude, FakeClock, Recorded, TestDb, config_with_llm, message, scratch_config, soak_now,
};
use observe_pipeline::Pipeline;
use observe_pipeline::batch::{self, BatchError, Collected, Submitted};
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;
use observe_pipeline::llm::ClaudeClient;
use observe_pipeline::replay::ReplayRange;
use observe_pipeline::stages::Understand;

const DUC_NHUAN: &str = "tai-phuong-duc-nhuan-100261109115503285.htm";
const CAN_THO: &str = "cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-trong-20-ngay-5142724.html";

async fn load(db: &TestDb, fixture: &str, url: &str) {
    let path = common::corpus_dir()
        .join("inbox")
        .join(format!("{fixture}.jsonl"));
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        if row["url"].as_str().unwrap().ends_with(url) {
            db.insert_raw_item(&row).await;
        }
    }
}

fn duc_nhuan_answer(confidence: f64) -> String {
    serde_json::json!({
        "category": "community",
        "summary": "Chủ tịch HĐND TP.HCM trao Huy hiệu Đảng tại phường Đức Nhuận",
        "mentions": [{"place": "phường Đức Nhuận", "role": "area", "district": ""}],
        "status": "info",
        "needs_location": false,
        "confidence": confidence
    })
    .to_string()
}

fn can_tho_answer() -> String {
    serde_json::json!({
        "category": "traffic",
        "summary": "Cao tốc TP.HCM đi Cần Thơ điều chỉnh giao thông trong 20 ngày",
        "mentions": [],
        "status": "planned",
        "needs_location": false,
        "confidence": 0.9
    })
    .to_string()
}

/// llm.yaml as the LLM stage tests have it, with a batch section at half price.
fn config_with_batch(name: &str, api_url: &str) -> std::path::PathBuf {
    let dir = config_with_llm(name, api_url, 5.0, 0);
    let path = dir.join("llm.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}batch: {{price_share: 0.5}}\n")).unwrap();
    dir
}

/// The Batches API stand-in: one batch, in progress until `ended` is set; in its results
/// the Đức Nhuận item is answered and every other item errored. Live Messages calls are
/// counted and answered for Cần Thơ.
struct FakeBatches {
    claude: FakeClaude,
    ended: Arc<AtomicBool>,
    live_calls: Arc<AtomicUsize>,
}

async fn fake_batches() -> FakeBatches {
    let ended = Arc::new(AtomicBool::new(false));
    let live_calls = Arc::new(AtomicUsize::new(0));
    let asked: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let (e, l) = (ended.clone(), live_calls.clone());
    let claude = FakeClaude::serve(Arc::new(move |(headers, body): &Recorded| {
        let line = headers.iter().find(|(k, _)| k == "@line").unwrap().1.clone();
        let batch = |status: &str| {
            Canned::ok(serde_json::json!({
                "id": "msgbatch_test", "type": "message_batch", "processing_status": status,
                "request_counts": {"processing": 0, "succeeded": 1, "errored": 1, "canceled": 0, "expired": 0}
            }))
        };
        if line.starts_with("POST /v1/messages/batches ") {
            let mut asked = asked.lock().unwrap();
            for request in body["requests"].as_array().unwrap() {
                asked.push((
                    request["custom_id"].as_str().unwrap().to_string(),
                    request["params"]["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                ));
            }
            batch("in_progress")
        } else if line.starts_with("GET /v1/messages/batches/msgbatch_test/results ") {
            // In reverse order: results come in any order.
            let lines: Vec<String> = asked
                .lock()
                .unwrap()
                .iter()
                .rev()
                .map(|(id, content)| {
                    let result = if content.contains("Đức Nhuận") {
                        serde_json::json!({"type": "succeeded",
                            "message": message("claude-opus-5-5", &duc_nhuan_answer(0.9), "end_turn")})
                    } else {
                        serde_json::json!({"type": "errored", "error": {"type": "error",
                            "error": {"type": "api_error", "message": "canned"}}})
                    };
                    serde_json::json!({"custom_id": id, "result": result}).to_string()
                })
                .collect();
            Canned::ok(serde_json::Value::String(lines.join("\n") + "\n"))
        } else if line.starts_with("GET /v1/messages/batches/msgbatch_test ") {
            batch(if e.load(Ordering::SeqCst) {
                "ended"
            } else {
                "in_progress"
            })
        } else if line.starts_with("POST /v1/messages ") {
            l.fetch_add(1, Ordering::SeqCst);
            Canned::ok(message("claude-opus-5-5", &can_tho_answer(), "end_turn"))
        } else {
            Canned::status(404, vec![])
        }
    }))
    .await;
    FakeBatches {
        claude,
        ended,
        live_calls,
    }
}

fn understand(config: &std::path::Path) -> Understand {
    Understand::load(
        &config.join("engine.yaml"),
        &config.join("categories.yaml"),
        &config.join("sources.yaml"),
        &config.join("llm.yaml"),
    )
    .unwrap()
}

fn range() -> ReplayRange<'static> {
    ReplayRange {
        stage: "understand",
        source_id: None,
        since: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap(),
        until: None,
        reason: "understand/1 on the soak days",
        selection: None,
    }
}

async fn states(db: &TestDb) -> Vec<String> {
    sqlx::query_scalar("SELECT state FROM pipeline.item_states ORDER BY raw_item_id")
        .fetch_all(&db.admin)
        .await
        .unwrap()
}

/// Two real items run once with the LLM off, so they wait in review.
async fn items_in_review(db: &TestDb, clock: &FakeClock) {
    load(db, "soak-20261109", DUC_NHUAN).await;
    load(db, "duplicates-20261111", CAN_THO).await;
    let pipeline = Pipeline::with_config(&scratch_config("batch-off")).unwrap();
    intake(&db.pipeline, clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    assert_eq!(states(db).await, vec!["in_review", "in_review"]);
}

#[tokio::test]
async fn a_batch_replay_lands_its_answers_as_decisions_at_half_the_cost() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now() + Duration::days(2));
    items_in_review(&db, &clock).await;
    let fake = fake_batches().await;
    let config = config_with_batch("batch", &fake.claude.url);
    let pipeline = Pipeline::with_config(&config).unwrap();
    let stage = understand(&config);
    let client = ClaudeClient::new().unwrap();

    // Sent: one question per item, asked as the stage asks it, without the refusal
    // fallback batches don't take; nothing is reset yet.
    let sent = batch::submit(&pipeline, &stage, &db.pipeline, &client, &range(), &clock)
        .await
        .unwrap();
    assert_eq!(
        sent,
        Submitted::Sent {
            batch_id: "msgbatch_test".into(),
            requests: 2
        }
    );
    let requests = fake.claude.sent();
    let (headers, body) = &requests[0];
    assert!(headers.iter().all(|(k, _)| k != "anthropic-beta"));
    let params = &body["requests"][0]["params"];
    assert!(
        body["requests"][0]["custom_id"]
            .as_str()
            .unwrap()
            .starts_with("item-")
    );
    assert_eq!(params["model"], "claude-opus-5-5");
    assert!(params.get("fallbacks").is_none());
    assert_eq!(params["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(states(&db).await, vec!["in_review", "in_review"]);
    let sent_at = clock.now();

    // Sent again (a retry after a timeout that looked like a failure): refused, the
    // questions are paid for already.
    let again = batch::submit(&pipeline, &stage, &db.pipeline, &client, &range(), &clock).await;
    assert!(
        matches!(again, Err(BatchError::Pending { items: 2, .. })),
        "{again:?}"
    );
    assert_eq!(fake.claude.sent().len(), 1);

    // Not ended yet: nothing read, nothing reset.
    let waiting = batch::collect(&pipeline, &config.join("llm.yaml"), &db.pipeline, &client, &clock)
        .await
        .unwrap();
    assert_eq!(
        waiting,
        vec![Collected::Waiting {
            batch_id: "msgbatch_test".into(),
            status: "in_progress".into()
        }]
    );
    assert_eq!(db.count("SELECT count(*) FROM pipeline.llm_calls").await, 0);

    // Ended, a day later, with the LLM switched off and the batch section gone meanwhile:
    // a batch sent is paid for, so it is still read, recorded, and the range reset.
    fake.ended.store(true, Ordering::SeqCst);
    let llm_yaml = config.join("llm.yaml");
    let on = std::fs::read_to_string(&llm_yaml).unwrap();
    let off = on
        .replace("enabled: true", "enabled: false")
        .replace("batch: {price_share: 0.5}\n", "");
    assert_ne!(on, off);
    std::fs::write(&llm_yaml, off).unwrap();
    clock.advance(Duration::days(1));
    let collected = batch::collect(&pipeline, &config.join("llm.yaml"), &db.pipeline, &client, &clock)
        .await
        .unwrap();
    assert_eq!(
        collected,
        vec![Collected::Replayed {
            batch_id: "msgbatch_test".into(),
            answers: 2,
            reset: 2
        }]
    );
    let calls: Vec<(String, String, f64, Option<String>)> =
        sqlx::query_as("SELECT task, outcome, cost_usd, batch_id FROM pipeline.llm_calls ORDER BY outcome")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(calls.len(), 2);
    // An errored request isn't billed.
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str(), calls[0].2),
        ("understand-batch", "error", 0.0)
    );
    // Half the live price of the same response: (120 × 4 + 80 × 20 + 2000 × 0.2) / 1e6 / 2.
    assert_eq!(
        (calls[1].0.as_str(), calls[1].1.as_str()),
        ("understand-batch", "ok")
    );
    assert!((calls[1].2 - 0.00124).abs() < 1e-9, "{}", calls[1].2);
    assert_eq!(calls[1].3.as_deref(), Some("msgbatch_test"));
    // Recorded on the day it was sent, the day its cost was capped against.
    assert_eq!(
        db.count(&format!(
            "SELECT count(*) FROM pipeline.llm_calls WHERE batch_id IS NOT NULL AND called_at = '{}'",
            sent_at.to_rfc3339()
        ))
        .await,
        2
    );
    std::fs::write(&llm_yaml, on).unwrap();

    // The stage uses the batch's answer without a live call; the errored one is asked live.
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(fake.live_calls.load(Ordering::SeqCst), 1);
    // About half the live cost: the live call for the same usage, next to the batch one.
    let (live_cost, batch_cost): (f64, f64) = sqlx::query_as(
        "SELECT (SELECT cost_usd FROM pipeline.llm_calls WHERE task = 'understand'),
                (SELECT cost_usd FROM pipeline.llm_calls WHERE task = 'understand-batch' AND outcome = 'ok')",
    )
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert!(
        (batch_cost * 2.0 - live_cost).abs() < 1e-12,
        "{batch_cost} vs {live_cost}"
    );
    let decided: Vec<(String, String, f32)> = sqlx::query_as(
        "SELECT category, decided_by, confidence FROM pipeline.understandings ORDER BY category",
    )
    .fetch_all(&db.admin)
    .await
    .unwrap();
    assert_eq!(decided.len(), 2);
    assert_eq!(
        (decided[0].0.as_str(), decided[0].1.as_str()),
        ("news/community", "llm:claude-opus-5-5@understand/1")
    );
    assert!((decided[0].2 - 0.9).abs() < 1e-6);
    assert_eq!(decided[1].0, "news/traffic");
    // Kept as examples for learning rules, as a live answer is.
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.examples WHERE decided_by LIKE 'llm:%'")
            .await,
        2
    );
    assert_eq!(
        db.count(
            "SELECT count(*) FROM pipeline.review_queue WHERE answered_at IS NULL AND withdrawn_at IS NULL"
        )
        .await,
        0
    );
    // Done: a later collect has nothing to do.
    assert!(
        batch::collect(&pipeline, &config.join("llm.yaml"), &db.pipeline, &client, &clock)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_batch_answer_below_the_threshold_goes_to_a_person_as_a_suggestion() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    load(&db, "soak-20261109", DUC_NHUAN).await;
    let pipeline = Pipeline::with_config(&scratch_config("batch-off")).unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let ended = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicUsize::new(0));
    let (e, l) = (ended.clone(), live.clone());
    let claude = FakeClaude::serve(Arc::new(move |(headers, body): &Recorded| {
        let line = headers.iter().find(|(k, _)| k == "@line").unwrap().1.clone();
        if line.starts_with("POST /v1/messages/batches ") {
            let id = body["requests"][0]["custom_id"].as_str().unwrap().to_string();
            e.store(true, Ordering::SeqCst);
            *ID.lock().unwrap() = id;
            Canned::ok(serde_json::json!({"id": "msgbatch_unsure", "processing_status": "in_progress"}))
        } else if line.starts_with("GET /v1/messages/batches/msgbatch_unsure/results ") {
            let id = ID.lock().unwrap().clone();
            let result = serde_json::json!({"custom_id": id, "result": {"type": "succeeded",
                "message": message("claude-opus-5-5", &duc_nhuan_answer(0.4), "end_turn")}});
            Canned::ok(serde_json::Value::String(result.to_string()))
        } else if line.starts_with("GET /v1/messages/batches/msgbatch_unsure ") {
            Canned::ok(serde_json::json!({"id": "msgbatch_unsure", "processing_status": "ended"}))
        } else {
            l.fetch_add(1, Ordering::SeqCst);
            Canned::status(500, vec![])
        }
    }))
    .await;
    static ID: Mutex<String> = Mutex::new(String::new());
    let config = config_with_batch("batch-unsure", &claude.url);
    let pipeline = Pipeline::with_config(&config).unwrap();
    let stage = understand(&config);
    let client = ClaudeClient::new().unwrap();
    batch::submit(&pipeline, &stage, &db.pipeline, &client, &range(), &clock)
        .await
        .unwrap();
    assert!(ended.load(Ordering::SeqCst));
    batch::collect(&pipeline, &config.join("llm.yaml"), &db.pipeline, &client, &clock)
        .await
        .unwrap();
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.llm_calls WHERE outcome = 'unsure'")
            .await,
        1
    );
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(live.load(Ordering::SeqCst), 0);
    assert_eq!(states(&db).await, vec!["in_review"]);
    let (reason, suggestion): (String, serde_json::Value) = sqlx::query_as(
        "SELECT reason, suggestion FROM pipeline.review_queue
          WHERE answered_at IS NULL AND withdrawn_at IS NULL",
    )
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert_eq!(reason, "unsure");
    assert_eq!(suggestion["category"], "news/community");
}

#[tokio::test]
async fn without_a_batch_section_or_for_another_stage_a_batch_replay_is_refused() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let claude = FakeClaude::start(vec![]).await;
    let client = ClaudeClient::new().unwrap();

    let config = config_with_llm("no-batch", &claude.url, 5.0, 0);
    let pipeline = Pipeline::with_config(&config).unwrap();
    let refused = batch::submit(
        &pipeline,
        &understand(&config),
        &db.pipeline,
        &client,
        &range(),
        &clock,
    )
    .await;
    assert!(matches!(refused, Err(BatchError::NoBatchSettings)), "{refused:?}");

    let config = config_with_batch("batch-stage", &claude.url);
    let pipeline = Pipeline::with_config(&config).unwrap();
    let mut other = range();
    other.stage = "resolve";
    let refused = batch::submit(
        &pipeline,
        &understand(&config),
        &db.pipeline,
        &client,
        &other,
        &clock,
    )
    .await;
    assert!(matches!(refused, Err(BatchError::Stage(_))), "{refused:?}");

    // Another submit in progress (its lock held): refused until it is done.
    let mut other_submit = db.admin.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(hashtext('observe-pipeline batch submit'))")
        .execute(&mut *other_submit)
        .await
        .unwrap();
    let busy = batch::submit(
        &pipeline,
        &understand(&config),
        &db.pipeline,
        &client,
        &range(),
        &clock,
    )
    .await;
    assert!(matches!(busy, Err(BatchError::Busy)), "{busy:?}");
    assert!(claude.sent().is_empty());
}

#[tokio::test]
async fn with_no_question_for_the_llm_the_replay_runs_at_once() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    load(&db, "soak-20261109", DUC_NHUAN).await;
    let claude = FakeClaude::start(vec![Canned::ok(message(
        "claude-opus-5-5",
        &duc_nhuan_answer(0.9),
        "end_turn",
    ))])
    .await;
    // Understood live: the sure answer is this model and prompt's already.
    let config = config_with_batch("batch-none", &claude.url);
    let pipeline = Pipeline::with_config(&config).unwrap();
    intake(&db.pipeline, &clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(claude.sent().len(), 1);

    let client = ClaudeClient::new().unwrap();
    let done = batch::submit(
        &pipeline,
        &understand(&config),
        &db.pipeline,
        &client,
        &range(),
        &clock,
    )
    .await
    .unwrap();
    assert!(matches!(done, Submitted::Replayed { .. }), "{done:?}");
    assert_eq!(claude.sent().len(), 1);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.llm_batches").await, 0);
}

#[tokio::test]
async fn a_batch_is_capped_with_its_estimate_and_counts_toward_its_day_until_collected() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now() + Duration::days(2));
    items_in_review(&db, &clock).await;
    // One earlier live answer of the model (yesterday): what the estimate goes by.
    sqlx::query(
        "INSERT INTO pipeline.llm_calls (task, model, prompt_version, settings_hash, cost_usd, latency_ms, outcome,
             called_at)
         VALUES ('understand', 'claude-opus-5-5', 'understand/1', 'x', 0.004, 1, 'ok', $1)",
    )
    .bind(clock.now() - Duration::days(1))
    .execute(&db.admin)
    .await
    .unwrap();
    let fake = fake_batches().await;
    let client = ClaudeClient::new().unwrap();

    // 2 questions × 0.004 US$ × 0.5 = 0.004 US$: past a cap of 0.003.
    let tight = config_with_batch("batch-cap", &fake.claude.url);
    let llm_yaml = tight.join("llm.yaml");
    let text = std::fs::read_to_string(&llm_yaml).unwrap();
    std::fs::write(
        &llm_yaml,
        text.replace("daily_spend_cap_usd: 5", "daily_spend_cap_usd: 0.003"),
    )
    .unwrap();
    let pipeline = Pipeline::with_config(&tight).unwrap();
    let refused = batch::submit(
        &pipeline,
        &understand(&tight),
        &db.pipeline,
        &client,
        &range(),
        &clock,
    )
    .await;
    assert!(
        matches!(refused, Err(BatchError::Budget { estimate, .. }) if (estimate - 0.004).abs() < 1e-12),
        "{refused:?}"
    );
    assert!(fake.claude.sent().is_empty());

    // Within the cap: sent, and its estimate counts toward today until it is collected.
    let config = config_with_batch("batch-cap-ok", &fake.claude.url);
    let pipeline = Pipeline::with_config(&config).unwrap();
    batch::submit(
        &pipeline,
        &understand(&config),
        &db.pipeline,
        &client,
        &range(),
        &clock,
    )
    .await
    .unwrap();
    let spent = observe_pipeline::llm::spent_today(&db.pipeline, clock.now())
        .await
        .unwrap();
    assert!((spent - 0.004).abs() < 1e-12, "{spent}");
}
