//! Category proposals (docs/specs/categories.md, "Proposals and approval"; implementation
//! plan slice K.6) at the `pipeline-ops` seam: `observe-pipeline categories proposals /
//! approve / reject / flagged` as the library runs them ([`observe_pipeline::proposals`]),
//! on items the whole pipeline understood through the LLM's local stand-in
//! (common::FakeClaude). Read back: the command's answer, `categories.yaml`, and
//! `pipeline.understandings` after the workers ran again.
//!
//! The items are format items: the real Đức Nhuận soak row with its text replaced by posts
//! of the kind the Threads trial brought in (a cat hotel, pet grooming, a scam), invented
//! names, no contact. The answers are written in `understand/5`'s documented shape; no real
//! `understand/5` answer is recorded yet.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Duration;
use common::{Canned, FakeClaude, FakeClock, Recorded, TestDb, config_with_llm, message, soak_now};
use observe_pipeline::Pipeline;
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;
use observe_pipeline::proposals::{self, Approved, Ops, Replayed};

const DUC_NHUAN: &str = "tai-phuong-duc-nhuan-100261109115503285.htm";

/// Six posts that are neither a rental nor a sale nor any listed service in the LLM's
/// eyes: each proposes `classified/pet_care`. Different enough not to be copies.
const PET_POSTS: [&str; 6] = [
    "Khách sạn mèo ở Phú Nhuận nhận giữ mèo dịp Tết, phòng riêng có camera, cho ăn ba bữa mỗi ngày.",
    "Spa thú cưng mới mở gần chợ Bà Chiểu: tắm, cắt tỉa lông chó mèo, cắt móng, vệ sinh tai, có đưa đón.",
    "Nhận trông chó theo ngày cho các bạn đi công tác, sân rộng, dắt đi dạo sáng chiều ở công viên Gia Định.",
    "Lớp huấn luyện chó cơ bản cuối tuần: ngồi, nằm, đi cạnh chủ, không sủa bậy; nhóm nhỏ năm bé.",
    "Dịch vụ tiêm phòng tại nhà cho mèo con, bác sĩ thú y đến tận nơi khu Bình Thạnh và Gò Vấp.",
    "Cửa hàng phụ kiện thú cưng giảm giá cát vệ sinh, pate, đồ chơi cho mèo trong tháng này ở Tân Bình.",
];

/// Four posts proposing another slug: fewer than five, never listed.
const AQUARIUM_POSTS: [&str; 4] = [
    "Nhận thiết kế hồ cá thủy sinh cho quán cà phê, bảo trì định kỳ hàng tháng.",
    "Cần thanh lý dàn đèn và lọc hồ cá rồng, ai quan tâm ghé xem ở Quận 3.",
    "Workshop trồng rêu thủy sinh cho người mới bắt đầu, mang về một bể mini.",
    "Tìm người chăm hồ cá koi sân vườn hai buổi một tuần khu Thảo Điền.",
];

/// A copy of the Đức Nhuận row with `text`, first seen at `seen` (the test's clock): intake
/// takes the rows first seen since its previous run (less an hour), so a row keeping the
/// soak's first sighting, inserted after the first intake, would never become an item.
async fn item(db: &TestDb, name: &str, text: &str, seen: chrono::DateTime<chrono::Utc>) -> i64 {
    let path = common::corpus_dir().join("inbox/soak-20261109.jsonl");
    let mut row: serde_json::Value = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|r| r["url"].as_str().unwrap().ends_with(DUC_NHUAN))
        .unwrap();
    row["external_id"] = serde_json::json!(name);
    row["url"] = serde_json::json!(format!("https://tuoitre.vn/{name}.htm"));
    row["title"] = serde_json::Value::Null;
    // A city hint, so the gate keeps them in scope.
    row["text"] = serde_json::json!(format!("{text} Ở Sài Gòn."));
    row["content_hash"] = serde_json::json!(name);
    row["first_seen_at"] = serde_json::json!(seen);
    db.insert_raw_item(&row).await
}

fn answer(category: &str, proposal: Option<(&str, &str, &str)>) -> serde_json::Value {
    let group = category.split('/').next().unwrap();
    serde_json::json!({
        "group": group,
        "category": category,
        "proposed_category": proposal.map(|(slug, vi, en)| serde_json::json!({"slug": slug, "label_vi": vi, "label_en": en})),
        "summary": "Dịch vụ cho thú cưng ở TP.HCM",
        "mentions": [],
        "status": "info",
        "needs_location": false,
        "people": [],
        "confidence": 0.9
    })
}

/// The summary the stand-in gives pet post `n`.
fn pet_summary(n: usize) -> String {
    format!("Bài thú cưng số {n} ở TP.HCM")
}

/// What the stand-in answers for an item block: a pet post is `classified/other` proposing
/// `pet_care` (four with the labels "Chăm sóc thú cưng" / "Pet care", two with "Dịch vụ thú
/// cưng" / "Pet services") while the list doesn't have it, and `classified/pet_care` once the
/// prompt lists it; an aquarium post proposes `aquarium`; any other post (a late one)
/// proposes `pet_care`.
fn answer_for(user: &str, listed: bool) -> serde_json::Value {
    let starts = |p: &str| user.contains(&p.chars().take(20).collect::<String>());
    if AQUARIUM_POSTS.iter().any(|p| starts(p)) {
        return answer("classified/other", Some(("aquarium", "Thủy sinh", "Aquariums")));
    }
    if listed {
        return answer("classified/pet_care", None);
    }
    let n = PET_POSTS.iter().position(|p| starts(p));
    let labels = match n {
        Some(4 | 5) => ("pet_care", "Dịch vụ thú cưng", "Pet services"),
        _ => ("pet_care", "Chăm sóc thú cưng", "Pet care"),
    };
    let mut answer = answer("classified/other", Some(labels));
    if let Some(n) = n {
        answer["summary"] = serde_json::json!(pet_summary(n));
    }
    answer
}

fn reply(answer: &serde_json::Value) -> Canned {
    Canned::ok(message("claude-opus-5-5", &answer.to_string(), "end_turn"))
}

/// The live stand-in, answering by [`answer_for`]; a batch (the batch tests) is answered by
/// it too: every request succeeds, its results available once `ended` is set.
struct Stand {
    claude: FakeClaude,
    ended: Arc<AtomicBool>,
    live: Arc<AtomicUsize>,
}

async fn stand_in() -> Stand {
    let ended = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicUsize::new(0));
    let asked: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let (e, l) = (ended.clone(), live.clone());
    let claude = FakeClaude::serve(Arc::new(move |(headers, body): &Recorded| {
        let line = headers
            .iter()
            .find(|(k, _)| k == "@line")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let batch = |status: &str| {
            Canned::ok(serde_json::json!({
                "id": "msgbatch_pets", "type": "message_batch", "processing_status": status,
                "request_counts": {"processing": 0, "succeeded": 1, "errored": 0, "canceled": 0, "expired": 0}
            }))
        };
        if line.starts_with("POST /v1/messages/batches ") {
            let mut asked = asked.lock().unwrap();
            for request in body["requests"].as_array().unwrap() {
                asked.push((
                    request["custom_id"].as_str().unwrap().to_string(),
                    request["params"].clone(),
                ));
            }
            batch("in_progress")
        } else if line.starts_with("GET /v1/messages/batches/msgbatch_pets/results ") {
            let lines: Vec<String> = asked
                .lock()
                .unwrap()
                .iter()
                .map(|(id, params)| {
                    let user = params["messages"][0]["content"].as_str().unwrap_or("");
                    let listed = params.to_string().contains("classified/pet_care");
                    let message = message(
                        "claude-opus-5-5",
                        &answer_for(user, listed).to_string(),
                        "end_turn",
                    );
                    serde_json::json!({"custom_id": id, "result": {"type": "succeeded", "message": message}})
                        .to_string()
                })
                .collect();
            Canned::ok(serde_json::Value::String(lines.join("\n") + "\n"))
        } else if line.starts_with("GET /v1/messages/batches/msgbatch_pets ") {
            batch(if e.load(Ordering::SeqCst) {
                "ended"
            } else {
                "in_progress"
            })
        } else {
            l.fetch_add(1, Ordering::SeqCst);
            let user = body["messages"][0]["content"].as_str().unwrap_or("");
            let listed = body.to_string().contains("classified/pet_care");
            reply(&answer_for(user, listed))
        }
    }))
    .await;
    Stand { claude, ended, live }
}

fn config_v5(name: &str, claude: &FakeClaude) -> std::path::PathBuf {
    let dir = config_with_llm(name, &claude.url, 5.0, 2);
    let llm = dir.join("llm.yaml");
    let text = std::fs::read_to_string(&llm).unwrap();
    std::fs::write(&llm, text.replace("prompt: '1'", "prompt: '5'")).unwrap();
    dir
}

/// As [`config_v5`], with a batch section at half price.
fn config_v5_batch(name: &str, claude: &FakeClaude) -> std::path::PathBuf {
    let dir = config_v5(name, claude);
    let llm = dir.join("llm.yaml");
    let text = std::fs::read_to_string(&llm).unwrap();
    std::fs::write(&llm, format!("{text}batch: {{price_share: 0.5}}\n")).unwrap();
    dir
}

struct Setup {
    db: TestDb,
    stand: Stand,
    config: std::path::PathBuf,
    clock: FakeClock,
    /// One pipeline for the whole test, as the running workers: its stages keep the list
    /// they last read until their re-read is due on its clock.
    pipeline: Pipeline,
    /// When the first pet post was understood; post `n` an hour later each.
    started: chrono::DateTime<chrono::Utc>,
    pets: Vec<i64>,
    aquariums: Vec<i64>,
}

/// The ten posts understood: the six pet posts one an hour, proposing `pet_care`, then the
/// four aquarium posts, proposing `aquarium`.
async fn understood_with(name: &str, config: fn(&str, &FakeClaude) -> std::path::PathBuf) -> Setup {
    let db = TestDb::new().await;
    let stand = stand_in().await;
    let config = config(name, &stand.claude);
    let clock = FakeClock::at(soak_now());
    let started = clock.now();
    let pipeline = Pipeline::with_config(&config).unwrap();
    let mut pets = Vec::new();
    for (n, text) in PET_POSTS.iter().enumerate() {
        pets.push(item(&db, &format!("pet-{n}"), text, clock.now()).await);
        run(&db, &pipeline, &clock).await;
        clock.advance(Duration::hours(1));
    }
    let mut aquariums = Vec::new();
    for (n, text) in AQUARIUM_POSTS.iter().enumerate() {
        aquariums.push(item(&db, &format!("aquarium-{n}"), text, clock.now()).await);
    }
    run(&db, &pipeline, &clock).await;
    Setup {
        db,
        stand,
        config,
        clock,
        pipeline,
        started,
        pets,
        aquariums,
    }
}

async fn understood(name: &str) -> Setup {
    understood_with(name, config_v5).await
}

async fn run(db: &TestDb, pipeline: &Pipeline, clock: &FakeClock) {
    intake(&db.pipeline, clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
}

async fn categories_of(db: &TestDb, ids: &[i64]) -> Vec<(String, Option<String>)> {
    sqlx::query_as(
        "SELECT category, proposed_category->>'slug' FROM pipeline.understandings
          WHERE raw_item_id = ANY($1) ORDER BY raw_item_id",
    )
    .bind(ids)
    .fetch_all(&db.admin)
    .await
    .unwrap()
}

fn listed(config: &std::path::Path) -> observe_pipeline::categories::Categories {
    observe_pipeline::categories::Categories::from_file(&config.join("categories.yaml")).unwrap()
}

async fn proposals_now(s: &Setup) -> Vec<proposals::Proposal> {
    proposals::list(&s.db.pipeline, &listed(&s.config), s.clock.now(), 7, 5)
        .await
        .unwrap()
}

fn ops<'a>(s: &'a Setup, client: &'a observe_pipeline::llm::ClaudeClient, batch_above: usize) -> Ops<'a> {
    Ops {
        pipeline: &s.pipeline,
        pool: &s.db.pipeline,
        config_dir: &s.config,
        client,
        clock: &s.clock,
        // No wait: the test's clock decides when the workers re-read the file.
        reload_wait: std::time::Duration::ZERO,
        batch_above,
    }
}

fn pet_care<'a>() -> observe_pipeline::categories::NewCategory<'a> {
    observe_pipeline::categories::NewCategory {
        id: "classified/pet_care",
        label_vi: "Chăm sóc thú cưng",
        label_en: "Pet care",
        colour: Some("#0e7490"),
        definition: Some("care for pets: boarding, grooming, training, a vet at home, pet supplies."),
    }
}

async fn decisions(db: &TestDb) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as(
        "SELECT category, decision, into_category FROM pipeline.category_proposals ORDER BY category",
    )
    .fetch_all(&db.admin)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_slug_proposed_for_five_items_in_seven_days_is_listed_with_its_commonest_labels_and_newest_samples()
{
    let s = understood("proposals-list").await;

    let found = proposals_now(&s).await;

    // Six pet posts: listed with the labels four of them gave and the three newest
    // summaries, newest first; four aquarium posts: not enough.
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        (
            found[0].category.as_str(),
            found[0].items,
            found[0].label_vi.as_str(),
            found[0].label_en.as_str()
        ),
        ("classified/pet_care", 6, "Chăm sóc thú cưng", "Pet care")
    );
    assert_eq!(found[0].samples, [pet_summary(5), pet_summary(4), pet_summary(3)]);
    // Every proposer is filed under the group's other meanwhile.
    assert!(
        categories_of(&s.db, &s.pets)
            .await
            .iter()
            .all(|c| *c == ("classified/other".to_string(), Some("pet_care".to_string())))
    );
}

#[tokio::test]
async fn the_window_is_the_seven_days_before_now() {
    let s = understood("proposals-window").await;

    // Exactly 7 days after the first pet post was understood: it is out, five are in.
    s.clock.advance(s.started + Duration::days(7) - s.clock.now());
    let found = proposals_now(&s).await;
    assert_eq!(found.iter().map(|p| p.items).collect::<Vec<_>>(), [5]);
    // An hour later the second is out too: four, not listed.
    s.clock.advance(Duration::hours(1));
    assert_eq!(proposals_now(&s).await, []);
}

#[tokio::test]
async fn a_category_added_to_categories_yaml_by_hand_is_no_longer_listed() {
    let s = understood("proposals-hand-added").await;
    let path = s.config.join("categories.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    let added = observe_pipeline::categories::add_category(&path, &text, &pet_care()).unwrap();
    std::fs::write(&path, added).unwrap();

    assert_eq!(proposals_now(&s).await, []);
}

#[tokio::test]
async fn approving_writes_the_category_and_its_proposers_move_once_their_worker_has_re_read_the_file() {
    let s = understood("proposals-approve").await;
    let client = observe_pipeline::llm::ClaudeClient::new().unwrap();
    let calls_before = s.stand.live.load(Ordering::SeqCst);
    let version_before: String = sqlx::query_scalar(
        "SELECT stage_versions->>'understand' FROM pipeline.item_states WHERE raw_item_id = $1",
    )
    .bind(s.pets[0])
    .fetch_one(&s.db.admin)
    .await
    .unwrap();

    let approved = proposals::approve(&ops(&s, &client, 50), &pet_care())
        .await
        .unwrap();

    assert_eq!(
        approved,
        Approved {
            written: true,
            items: 6,
            replayed: Replayed::Now { reset: 6 },
            still_proposing: 6
        }
    );
    let text = std::fs::read_to_string(s.config.join("categories.yaml")).unwrap();
    assert!(text.contains(
        "  - {id: classified/pet_care, label_vi: 'Chăm sóc thú cưng', label_en: 'Pet care', colour: '#0e7490', \
         definition: 'care for pets: boarding, grooming, training, a vet at home, pet supplies.'}\n  - {id: classified/other,"
    ));
    assert_eq!(
        decisions(&s.db).await,
        [("classified/pet_care".to_string(), "approved".to_string(), None)]
    );

    // The workers, at the same minute, still hold the old list: the items wait (a transient
    // error), with no LLM call and nothing filed under other again.
    run(&s.db, &s.pipeline, &s.clock).await;
    let waiting: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT state, last_error FROM pipeline.item_states WHERE raw_item_id = ANY($1) ORDER BY raw_item_id",
    )
    .bind(&s.pets)
    .fetch_all(&s.db.admin)
    .await
    .unwrap();
    assert!(
        waiting.iter().all(|(state, error)| state == "canonical"
            && error
                .as_deref()
                .is_some_and(|e| e.contains("doesn't list it yet"))),
        "{waiting:?}"
    );
    assert_eq!(s.stand.live.load(Ordering::SeqCst), calls_before);

    // Past their re-read (and the retry's backoff), they are asked again with the new list
    // and move into it.
    s.clock.advance(Duration::minutes(10));
    run(&s.db, &s.pipeline, &s.clock).await;
    assert_eq!(
        categories_of(&s.db, &s.pets).await,
        vec![("classified/pet_care".to_string(), None); 6]
    );
    assert_eq!(s.stand.live.load(Ordering::SeqCst), calls_before + 6);
    assert_eq!(
        proposals::proposing(&s.db.pipeline, "classified/pet_care")
            .await
            .unwrap(),
        0
    );
    // The others are untouched, and nothing proposed is listed any more.
    assert_eq!(
        categories_of(&s.db, &s.aquariums).await,
        vec![("classified/other".to_string(), Some("aquarium".to_string())); 4]
    );
    assert_eq!(proposals_now(&s).await, []);
    // The understand stage's version carries the new list's hash.
    let version_after: String = sqlx::query_scalar(
        "SELECT stage_versions->>'understand' FROM pipeline.item_states WHERE raw_item_id = $1",
    )
    .bind(s.pets[0])
    .fetch_one(&s.db.admin)
    .await
    .unwrap();
    assert_ne!(version_after, version_before);
    assert_eq!(version_after, format!("understand-2+{}", listed(&s.config).hash));
    assert_eq!(
        s.db.count("SELECT count(*) FROM read.categories_v1 WHERE id = 'classified/pet_care'")
            .await,
        1
    );
    // Approving again writes nothing and asks nothing more.
    let again = proposals::approve(&ops(&s, &client, 50), &pet_care())
        .await
        .unwrap();
    assert_eq!(
        again,
        Approved {
            written: false,
            items: 0,
            replayed: Replayed::Now { reset: 0 },
            still_proposing: 0
        }
    );
}

#[tokio::test]
async fn above_the_batch_threshold_an_approval_sends_its_proposers_as_a_batch() {
    let s = understood_with("proposals-batch", config_v5_batch).await;
    let client = observe_pipeline::llm::ClaudeClient::new().unwrap();
    let calls_before = s.stand.live.load(Ordering::SeqCst);

    let approved = proposals::approve(&ops(&s, &client, 2), &pet_care())
        .await
        .unwrap();

    assert!(
        matches!(
            &approved.replayed,
            Replayed::Batch(observe_pipeline::batch::Submitted::Sent { requests: 6, .. })
        ),
        "{approved:?}"
    );
    let sent: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT stage, selection FROM pipeline.llm_batches")
            .fetch_all(&s.db.admin)
            .await
            .unwrap();
    assert_eq!(
        sent,
        [(
            "understand".to_string(),
            Some("proposers:classified/pet_care".to_string())
        )]
    );
    // Nothing reset yet: the items wait for the answers.
    assert!(
        categories_of(&s.db, &s.pets)
            .await
            .iter()
            .all(|c| c.1.as_deref() == Some("pet_care"))
    );

    s.stand.ended.store(true, Ordering::SeqCst);
    s.clock.advance(Duration::minutes(2));
    let collected = observe_pipeline::batch::collect(
        &s.pipeline,
        &s.config.join("llm.yaml"),
        &s.db.pipeline,
        &client,
        &s.clock,
    )
    .await
    .unwrap();
    run(&s.db, &s.pipeline, &s.clock).await;

    assert!(
        matches!(
            &collected[..],
            [observe_pipeline::batch::Collected::Replayed { reset: 6, .. }]
        ),
        "{collected:?}"
    );
    assert_eq!(
        categories_of(&s.db, &s.pets).await,
        vec![("classified/pet_care".to_string(), None); 6]
    );
    // Answered by the batch: no live call.
    assert_eq!(s.stand.live.load(Ordering::SeqCst), calls_before);
}

#[tokio::test]
async fn an_approval_that_would_need_a_batch_it_cant_send_changes_nothing() {
    // No batch section in llm.yaml.
    let s = understood("proposals-no-batch").await;
    let client = observe_pipeline::llm::ClaudeClient::new().unwrap();
    let file_before = std::fs::read_to_string(s.config.join("categories.yaml")).unwrap();

    let err = proposals::approve(&ops(&s, &client, 2), &pet_care())
        .await
        .unwrap_err()
        .to_string();

    assert!(
        err.contains("no batch section") && err.contains("nothing was changed"),
        "{err}"
    );
    assert_eq!(
        std::fs::read_to_string(s.config.join("categories.yaml")).unwrap(),
        file_before
    );
    assert_eq!(decisions(&s.db).await, []);
    assert_eq!(proposals_now(&s).await.len(), 1);
}

#[tokio::test]
async fn into_an_existing_category_moves_the_proposers_without_asking_again_and_the_slug_isnt_listed_again() {
    let s = understood("proposals-into").await;
    let client = observe_pipeline::llm::ClaudeClient::new().unwrap();
    let calls_before = s.stand.live.load(Ordering::SeqCst);
    let file_before = std::fs::read_to_string(s.config.join("categories.yaml")).unwrap();

    let merged = proposals::merge(&ops(&s, &client, 50), "classified/pet_care", "classified/service")
        .await
        .unwrap();
    run(&s.db, &s.pipeline, &s.clock).await;

    assert_eq!(
        merged,
        Approved {
            written: false,
            items: 6,
            replayed: Replayed::Now { reset: 6 },
            still_proposing: 6
        }
    );
    assert_eq!(
        categories_of(&s.db, &s.pets).await,
        vec![("classified/service".to_string(), None); 6]
    );
    // The earlier answers were used again: no call, and the file is as it was.
    assert_eq!(s.stand.live.load(Ordering::SeqCst), calls_before);
    assert_eq!(
        std::fs::read_to_string(s.config.join("categories.yaml")).unwrap(),
        file_before
    );
    assert_eq!(proposals_now(&s).await, []);
    // A new post proposing it later goes there too.
    let late = item(
        &s.db,
        "pet-late",
        "Nhận cắt tỉa lông cho chó poodle tại nhà khu Quận 10 vào cuối tuần.",
        s.clock.now(),
    )
    .await;
    run(&s.db, &s.pipeline, &s.clock).await;
    assert_eq!(
        categories_of(&s.db, &[late]).await,
        [("classified/service".to_string(), None)]
    );
}

#[tokio::test]
async fn an_active_rule_giving_the_merged_category_agrees_with_an_llm_answer_proposing_it() {
    // Every rule-decided item audited.
    let s = understood_with("proposals-audit", |name, claude| {
        let dir = config_v5(name, claude);
        let engine = dir.join("engine.yaml");
        let text = std::fs::read_to_string(&engine).unwrap();
        std::fs::write(
            &engine,
            text.replace("audit_rate: 0.05", "audit_rate: 1.0")
                .replace("audit_rate_first_week: 0.10", "audit_rate_first_week: 1.0"),
        )
        .unwrap();
        dir
    })
    .await;
    let client = observe_pipeline::llm::ClaudeClient::new().unwrap();
    proposals::merge(&ops(&s, &client, 50), "classified/pet_care", "classified/service")
        .await
        .unwrap();
    let rules = s.config.join("rules/test-poodle.yaml");
    std::fs::write(
        &rules,
        "version: 1
rules:
  - id: test.poodle
    task: understand
    scope: global
    confidence: 0.95
    match: {contains: [poodle]}
    output: {category: classified/service, status: info, needs_location: false,
             summary: 'Dịch vụ cho thú cưng ở TP.HCM', mentions: [], people: []}
",
    )
    .unwrap();
    observe_pipeline::rule_store::load_file(&s.db.pipeline, &rules, s.clock.now())
        .await
        .unwrap();

    // The LLM, audited next to the rule, answers classified/other proposing pet_care.
    let late = item(
        &s.db,
        "pet-poodle",
        "Nhận cắt tỉa lông cho chó poodle tại nhà khu Quận 10 vào cuối tuần.",
        s.clock.now(),
    )
    .await;
    run(&s.db, &s.pipeline, &s.clock).await;

    let audits: Vec<(String, bool)> =
        sqlx::query_as("SELECT kind, agreed FROM pipeline.rule_audits WHERE raw_item_id = $1")
            .bind(late)
            .fetch_all(&s.db.admin)
            .await
            .unwrap();
    assert_eq!(audits, [("audit".to_string(), true)]);
}

#[tokio::test]
async fn a_merge_must_name_an_existing_category_of_the_proposals_group_other_than_its_other() {
    let s = understood("proposals-into-refused").await;
    let client = observe_pipeline::llm::ClaudeClient::new().unwrap();
    for (category, into, why) in [
        ("classified/pet_care", "classified/pets", "not in categories.yaml"),
        ("classified/pet_care", "news/community", "group"),
        ("classified/pet_care", "classified/other", "reject"),
        ("classified/rental", "classified/service", "approved"),
        ("classified/zoo", "classified/service", "no item proposes"),
    ] {
        let err = proposals::merge(&ops(&s, &client, 50), category, into)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(why), "{category} into {into}: {err}");
    }
    // Nothing recorded: still listed.
    assert_eq!(decisions(&s.db).await, []);
    assert_eq!(proposals_now(&s).await.len(), 1);
}

#[tokio::test]
async fn a_rejected_proposal_isnt_listed_again_and_its_items_stay_under_other() {
    let s = understood("proposals-reject").await;
    let list = listed(&s.config);

    proposals::reject(&s.db.pipeline, &list, "classified/pet_care", s.clock.now())
        .await
        .unwrap();

    assert_eq!(proposals_now(&s).await, []);
    assert!(
        categories_of(&s.db, &s.pets)
            .await
            .iter()
            .all(|c| c.0 == "classified/other")
    );
    for (category, why) in [
        ("classified/rental", "approved"),
        ("classified/zoo", "no item proposes"),
    ] {
        let err = proposals::reject(&s.db.pipeline, &list, category, s.clock.now())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(why), "{category}: {err}");
    }
}

#[tokio::test]
async fn recurring_flagged_items_the_llm_decided_are_listed_by_signature() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    // Two deposit-first job offers of one format (their first twelve words: one
    // signature), which no spam pattern of the gate matches: the LLM flags them.
    let first = item(
        &db,
        "scam-1",
        "Tuyển cộng tác viên nhập liệu tại nhà mỗi ngày hai giờ, đóng phí hồ sơ trước \
         để được giao việc, hoàn lại sau tháng đầu, ưu tiên sinh viên và mẹ bỉm sữa.",
        clock.now(),
    )
    .await;
    let second = item(
        &db,
        "scam-2",
        "Tuyển cộng tác viên nhập liệu tại nhà mỗi ngày hai giờ, gửi trước một khoản \
         ký quỹ cho công ty, nhận tài liệu qua thư, làm trên điện thoại cũng được.",
        clock.now(),
    )
    .await;
    let claude = FakeClaude::serve(std::sync::Arc::new(|_: &Recorded| {
        let mut answer = answer("flagged/scam", None);
        answer["summary"] = serde_json::json!("Tuyển cộng tác viên đòi đặt cọc trước");
        Canned::ok(message("claude-opus-5-5", &answer.to_string(), "end_turn"))
    }))
    .await;
    let config = config_v5("proposals-flagged", &claude);
    let pipeline = Pipeline::with_config(&config).unwrap();
    run(&db, &pipeline, &clock).await;
    assert_eq!(
        categories_of(&db, &[first, second]).await,
        vec![("flagged/scam".to_string(), None); 2]
    );

    let found = proposals::flagged(&db.pipeline, clock.now(), 7, 2).await.unwrap();

    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        (
            found[0].category.as_str(),
            found[0].items,
            found[0].sample.as_str()
        ),
        ("flagged/scam", 2, "Tuyển cộng tác viên đòi đặt cọc trước")
    );
}
