//! `understand/5` (docs/specs/categories.md, "The understand answer"; implementation plan
//! slice K.3) at the seams the categories spec names: the LLM adapter against a local
//! stand-in of the Claude API (common::FakeClaude), the whole pipeline from the inbox, and
//! the review queue. Rows read back: `pipeline.understandings`, the item's state, and the
//! `private` schema read as the admin role.
//!
//! The listings are format items: a real soak row (the Đức Nhuận item) with its text
//! replaced by a listing of the kind the Threads trial brought in, with reserved numbers
//! (+84 9000 000xx) and invented names and addresses. Real listings carry personal data and
//! stay in the local corpus. The answers are written in `understand/5`'s documented shape;
//! no real `understand/5` answer has been recorded yet (that is the operator-run eval).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{Canned, FakeClaude, FakeClock, Recorded, TestDb, config_with_llm, message, soak_now};
use observe_pipeline::Pipeline;
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;
use observe_pipeline::review;

const DUC_NHUAN: &str = "tai-phuong-duc-nhuan-100261109115503285.htm";

/// A room listing with one ad signal (the phone), so the gate lets it through to
/// understanding: a phone and an email, masked as `[số điện thoại 1]` and `[email 1]`.
const ROOM: &str = "Phòng trọ trống ở phường Bình Thạnh, Sài Gòn: có máy lạnh, gác lửng, giờ giấc tự do. \
                    Gọi chị Lan 0900 000 021 hoặc gửi thư về PhongTro.Lan@example.vn";

/// The real Đức Nhuận soak row, or (with `text`) a copy of it with that text instead, under
/// its own id.
async fn item(db: &TestDb, name: &str, text: Option<&str>) -> i64 {
    item_titled(db, name, None, text).await
}

/// As [`item`], with a title for the copy.
async fn item_titled(db: &TestDb, name: &str, title: Option<&str>, text: Option<&str>) -> i64 {
    let path = common::corpus_dir().join("inbox/soak-20261109.jsonl");
    let mut row: serde_json::Value = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|r| r["url"].as_str().unwrap().ends_with(DUC_NHUAN))
        .unwrap();
    if let Some(text) = text {
        row["external_id"] = serde_json::json!(name);
        row["url"] = serde_json::json!(format!("https://tuoitre.vn/{name}.htm"));
        row["title"] = serde_json::json!(title);
        row["text"] = serde_json::json!(text);
        row["content_hash"] = serde_json::json!(name);
    }
    db.insert_raw_item(&row).await
}

/// A config folder whose llm.yaml asks with `understand/5`.
fn config_v5(name: &str, claude: &FakeClaude) -> std::path::PathBuf {
    let dir = config_with_llm(name, &claude.url, 5.0, 2);
    let llm = dir.join("llm.yaml");
    let text = std::fs::read_to_string(&llm).unwrap();
    std::fs::write(&llm, text.replace("prompt: '1'", "prompt: '5'")).unwrap();
    dir
}

/// The room listing's answer, as `understand/5` gives it.
fn room_answer() -> serde_json::Value {
    serde_json::json!({
        "group": "classified",
        "category": "classified/rental",
        "proposed_category": null,
        "summary": "Phòng trọ có máy lạnh, gác lửng cho thuê ở phường Bình Thạnh",
        "mentions": [{"place": "phường Bình Thạnh", "role": "area", "district": ""}],
        "status": "info",
        "needs_location": false,
        "people": [{"name": "chị Lan", "role": "landlord", "contacts": [
            {"kind": "phone", "value": "[số điện thoại 1]"},
            {"kind": "email", "value": "[email 1]"}
        ]}],
        "confidence": 0.9
    })
}

/// The Đức Nhuận item's answer, as `understand/5` gives it: news, nobody in it.
fn news_answer() -> serde_json::Value {
    serde_json::json!({
        "group": "news",
        "category": "news/community",
        "proposed_category": null,
        "summary": "Chủ tịch HĐND TP.HCM trao Huy hiệu Đảng tại phường Đức Nhuận",
        "mentions": [{"place": "phường Đức Nhuận", "role": "area", "district": ""}],
        "status": "info",
        "needs_location": false,
        "people": [],
        "confidence": 0.9
    })
}

fn reply(answer: &serde_json::Value) -> Canned {
    Canned::ok(message("claude-opus-5-5", &answer.to_string(), "end_turn"))
}

/// A stand-in answering by the item asked about: the first `answers` entry whose marker is
/// in the request's item block.
async fn claude_answering(answers: Vec<(&'static str, serde_json::Value)>) -> FakeClaude {
    FakeClaude::serve(std::sync::Arc::new(move |(_, body): &Recorded| {
        let user = body["messages"][0]["content"].as_str().unwrap_or("");
        answers
            .iter()
            .find(|(marker, _)| user.contains(marker))
            .map(|(_, answer)| reply(answer))
            .unwrap_or_else(|| Canned::status(500, vec![]))
    }))
    .await
}

async fn run(db: &TestDb, config: &std::path::Path, clock: &FakeClock) -> Pipeline {
    let pipeline = Pipeline::with_config(config).unwrap();
    intake(&db.pipeline, clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    pipeline
}

async fn state(db: &TestDb, id: i64) -> String {
    sqlx::query_scalar("SELECT state FROM pipeline.item_states WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

type PersonRow = (i64, i32, String, String, String, String);
type ContactRow = (i64, Option<i32>, String, String, String);

/// The private rows, read as the admin role.
async fn private_rows(db: &TestDb) -> (Vec<PersonRow>, Vec<ContactRow>) {
    let admin = db.as_role("admin_reader").await;
    let people = sqlx::query_as(
        "SELECT raw_item_id, position, name, role, source, decision FROM private.item_people
          ORDER BY raw_item_id, position",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    let contacts = sqlx::query_as(
        "SELECT raw_item_id, person, kind, value, source FROM private.item_contacts
          ORDER BY raw_item_id, kind, value",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    (people, contacts)
}

#[tokio::test]
async fn a_listing_is_understood_as_a_classified_and_its_people_are_kept_privately_with_real_values() {
    let db = TestDb::new().await;
    let news = item(&db, "", None).await;
    let room = item(&db, "room", Some(ROOM)).await;
    let claude = claude_answering(vec![("Phòng trọ", room_answer()), ("Đức Nhuận", news_answer())]).await;
    run(&db, &config_v5("v5-room", &claude), &FakeClock::at(soak_now())).await;

    let understood: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT raw_item_id, category, decided_by FROM pipeline.understandings ORDER BY raw_item_id",
    )
    .fetch_all(&db.admin)
    .await
    .unwrap();
    let by = "llm:claude-opus-5-5@understand/5".to_string();
    assert_eq!(
        understood,
        [
            (news, "news/community".to_string(), by.clone()),
            (room, "classified/rental".to_string(), by.clone())
        ]
    );

    // The people, with the item's real values for the tokens (the phone as +84…, the email
    // in lower case), read as the admin role; nobody for the news item.
    let (people, contacts) = private_rows(&db).await;
    assert_eq!(
        people,
        [(
            room,
            0,
            "chị Lan".to_string(),
            "landlord".to_string(),
            "llm".to_string(),
            by.clone()
        )]
    );
    assert_eq!(
        contacts,
        [
            (
                room,
                Some(0),
                "email".to_string(),
                "phongtro.lan@example.vn".to_string(),
                "llm".to_string()
            ),
            (
                room,
                Some(0),
                "phone".to_string(),
                "+84900000021".to_string(),
                "llm".to_string()
            ),
        ]
    );

    // What was asked: the category list from categories.yaml in the system block, the same
    // bytes for both items; the listing's ad signals as a hint in its item block; no
    // contact leaves the host.
    let sent = claude.sent();
    assert_eq!(sent.len(), 2);
    let system = sent[0].1["system"].to_string();
    assert_eq!(system, sent[1].1["system"].to_string());
    for id in [
        "news/traffic",
        "whats_on/event",
        "classified/rental",
        "flagged/scam",
    ] {
        assert!(system.contains(id), "{id} not in the prompt");
    }
    assert!(!system.contains("{{categories}}"));
    let schema = &sent[0].1["output_config"]["format"]["schema"];
    let listed: Vec<&str> = schema["properties"]["category"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(listed.contains(&"classified/rental") && listed.contains(&"news/other"));
    assert_eq!(
        schema["properties"]["group"]["enum"],
        serde_json::json!(["news", "whats_on", "classified", "flagged"])
    );
    let user_of = |marker: &str| {
        sent.iter()
            .map(|(_, body)| body["messages"][0]["content"].as_str().unwrap().to_string())
            .find(|u| u.contains(marker))
            .unwrap()
    };
    let listing = user_of("Phòng trọ");
    assert!(listing.contains("ad signals: phone\n"), "{listing}");
    assert!(
        listing.contains("Gọi chị Lan [số điện thoại 1] hoặc gửi thư về [email 1]"),
        "{listing}"
    );
    assert!(!listing.contains("0900") && !listing.contains('@'), "{listing}");
    // An item without ad signals gets no hint line.
    let news_signals: Vec<String> =
        sqlx::query_scalar("SELECT ad_signals FROM pipeline.quality_verdicts WHERE raw_item_id = $1")
            .bind(news)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(
        user_of("Đức Nhuận").contains("ad signals:"),
        !news_signals.is_empty(),
        "{news_signals:?}"
    );
}

#[tokio::test]
async fn an_answer_naming_a_token_the_item_lacks_is_asked_again_and_then_goes_to_review() {
    let db = TestDb::new().await;
    let room = item(&db, "room", Some(ROOM)).await;
    let mut unknown = room_answer();
    unknown["people"][0]["contacts"][0]["value"] = serde_json::json!("[số điện thoại 2]");
    let claude = FakeClaude::start(vec![reply(&unknown), reply(&unknown)]).await;
    run(&db, &config_v5("v5-token", &claude), &FakeClock::at(soak_now())).await;

    let outcomes: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT outcome, error FROM pipeline.llm_calls ORDER BY id")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(outcomes.len(), 2);
    for (outcome, error) in &outcomes {
        assert_eq!(outcome, "invalid");
        assert!(
            error.as_deref().unwrap().contains("[số điện thoại 2]"),
            "{error:?}"
        );
    }
    assert_eq!(state(&db, room).await, "in_review");
    assert_eq!(
        review::open(&db.pipeline, "understand", 10).await.unwrap()[0].reason,
        "invalid"
    );
    let (people, contacts) = private_rows(&db).await;
    assert!(people.is_empty() && contacts.is_empty());
}

#[tokio::test]
async fn a_category_outside_its_group_missing_people_or_a_contact_in_the_summary_is_invalid_and_asked_again()
{
    let with_summary = |summary: &str| {
        let mut a = room_answer();
        a["summary"] = serde_json::json!(summary);
        a
    };
    for (name, wrong) in [
        (
            "summary-link",
            with_summary("Phòng trọ cho thuê ở phường Bình Thạnh, xem zalo.me/phongtrolan"),
        ),
        (
            "summary-url",
            with_summary("Phòng trọ cho thuê ở phường Bình Thạnh, ảnh tại https://example.vn/phong"),
        ),
        (
            "summary-handle",
            with_summary("Phòng trọ cho thuê ở phường Bình Thạnh, nhắn @phongtrolan"),
        ),
        (
            "summary-token",
            with_summary("Phòng trọ cho thuê ở phường Bình Thạnh, gọi [số điện thoại 1]"),
        ),
        ("group", {
            let mut a = room_answer();
            a["group"] = serde_json::json!("news");
            a
        }),
        ("people", {
            let mut a = room_answer();
            a.as_object_mut().unwrap().remove("people");
            a
        }),
        ("news-people", {
            // News never records anyone.
            let mut a = room_answer();
            a["group"] = serde_json::json!("news");
            a["category"] = serde_json::json!("news/other");
            a
        }),
        ("proposal", {
            let mut a = room_answer();
            // A proposal is for an item filed under its group's other.
            a["proposed_category"] =
                serde_json::json!({"slug": "dorm", "label_vi": "Ký túc xá", "label_en": "Dorm"});
            a
        }),
    ] {
        let db = TestDb::new().await;
        let room = item(&db, "room", Some(ROOM)).await;
        let claude = FakeClaude::start(vec![reply(&wrong), reply(&room_answer())]).await;
        run(
            &db,
            &config_v5(&format!("v5-{name}"), &claude),
            &FakeClock::at(soak_now()),
        )
        .await;

        let outcomes: Vec<String> = sqlx::query_scalar("SELECT outcome FROM pipeline.llm_calls ORDER BY id")
            .fetch_all(&db.admin)
            .await
            .unwrap();
        assert_eq!(outcomes, ["invalid", "ok"], "{name}");
        let category: String =
            sqlx::query_scalar("SELECT category FROM pipeline.understandings WHERE raw_item_id = $1")
                .bind(room)
                .fetch_one(&db.admin)
                .await
                .unwrap();
        assert_eq!(category, "classified/rental", "{name}");
    }
}

#[tokio::test]
async fn an_item_filed_under_other_keeps_the_category_it_proposes() {
    let db = TestDb::new().await;
    let text = "Khách sạn mèo ở phường Bình Thạnh, Sài Gòn nhận giữ mèo dịp Tết, phòng riêng có camera. \
                Gọi anh Huy 0900 000 022";
    let hotel = item(&db, "cat-hotel", Some(text)).await;
    let mut answer = room_answer();
    answer["category"] = serde_json::json!("classified/other");
    answer["proposed_category"] =
        serde_json::json!({"slug": "pet_care", "label_vi": "Chăm sóc thú cưng", "label_en": "Pet care"});
    answer["summary"] = serde_json::json!("Khách sạn mèo nhận giữ mèo dịp Tết ở phường Bình Thạnh");
    answer["people"] = serde_json::json!([{"name": "anh Huy", "role": "service_provider",
        "contacts": [{"kind": "phone", "value": "[số điện thoại 1]"}]}]);
    // Once the category is approved, the item is asked again and moves into it.
    let mut moved = answer.clone();
    moved["category"] = serde_json::json!("classified/pet_care");
    moved["proposed_category"] = serde_json::Value::Null;
    let claude = FakeClaude::start(vec![reply(&answer), reply(&moved)]).await;
    let config = config_v5("v5-proposal", &claude);
    let clock = FakeClock::at(soak_now());
    let pipeline = run(&db, &config, &clock).await;

    let (category, proposed): (String, Option<serde_json::Value>) = sqlx::query_as(
        "SELECT category, proposed_category FROM pipeline.understandings WHERE raw_item_id = $1",
    )
    .bind(hotel)
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert_eq!(category, "classified/other");
    assert_eq!(
        proposed,
        Some(
            serde_json::json!({"slug": "pet_care", "label_vi": "Chăm sóc thú cưng", "label_en": "Pet care"})
        )
    );

    // The operator approves classified/pet_care (what K.6's command will write), and the
    // item is understood again: the stored answer isn't reused.
    let yaml = config.join("categories.yaml");
    let mut text = std::fs::read_to_string(&yaml).unwrap();
    text.push_str(
        "\n  - {id: classified/pet_care, label_vi: Chăm sóc thú cưng, label_en: Pet care, colour: '#ca8a04'}\n",
    );
    std::fs::write(&yaml, text).unwrap();
    clock.advance(chrono::Duration::minutes(2));
    replay_understand(&pipeline, &db, &clock).await;

    assert_eq!(claude.sent().len(), 2);
    let (category, proposed): (String, Option<serde_json::Value>) = sqlx::query_as(
        "SELECT category, proposed_category FROM pipeline.understandings WHERE raw_item_id = $1",
    )
    .bind(hotel)
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert_eq!((category.as_str(), proposed), ("classified/pet_care", None));
}

/// Replays every item from understanding and runs the pipeline.
async fn replay_understand(pipeline: &Pipeline, db: &TestDb, clock: &FakeClock) {
    let range = observe_pipeline::replay::ReplayRange {
        stage: "understand",
        source_id: None,
        since: soak_now() - chrono::Duration::days(30),
        until: None,
        reason: "test",
        selection: None,
    };
    observe_pipeline::replay::replay(pipeline, &db.pipeline, &range, clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
}

/// A comment under `id`, attached at `at`: an answer given before it isn't reused.
async fn attach_comment(db: &TestDb, id: i64, text: &str, at: chrono::DateTime<chrono::Utc>) {
    let mut row: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(r) FROM ingest.raw_items r WHERE id = $1")
            .bind(id)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    let name = format!("comment-{id}-{}", at.timestamp());
    row["parent_external_id"] = row["external_id"].clone();
    row["external_id"] = serde_json::json!(name);
    row["url"] = serde_json::json!(format!("https://tuoitre.vn/{name}"));
    row["title"] = serde_json::Value::Null;
    row["text"] = serde_json::json!(text);
    row["content_hash"] = serde_json::json!(name);
    let context = db.insert_raw_item(&row).await;
    sqlx::query(
        "INSERT INTO pipeline.item_contexts (raw_item_id, context_raw_item_id, kind, request_id, round, attached_at)
         VALUES ($1, $2, 'comment', 0, 0, $3)",
    )
    .bind(id)
    .bind(context)
    .bind(at)
    .execute(&db.admin)
    .await
    .unwrap();
}

/// A stand-in giving `answers` in turn, the last one again after that.
async fn claude_in_turn(answers: Vec<serde_json::Value>) -> FakeClaude {
    let next = std::sync::atomic::AtomicUsize::new(0);
    FakeClaude::serve(std::sync::Arc::new(move |_: &Recorded| {
        let n = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        reply(&answers[n.min(answers.len() - 1)])
    }))
    .await
}

/// The job offer that asks for a deposit first, as understand/5 flags it.
const DEPOSIT_JOB: &str = "Cần người đóng gói hàng tại nhà ở Sài Gòn, trả theo ngày, nhận việc ngay sau khi \
                           chuyển khoản 500 nghìn tiền cọc đồng phục. Gọi cô Mai 0900 000 023";

fn scam_answer() -> serde_json::Value {
    serde_json::json!({
        "group": "flagged",
        "category": "flagged/scam",
        "proposed_category": null,
        "summary": "Tuyển người đóng gói hàng tại nhà, đòi chuyển khoản tiền cọc trước",
        "mentions": [],
        "status": "info",
        "needs_location": false,
        "people": [{"name": "cô Mai", "role": "scammer_suspect",
                    "contacts": [{"kind": "phone", "value": "[số điện thoại 1]"}]}],
        "confidence": 0.9
    })
}

#[tokio::test]
async fn an_item_the_llm_flags_goes_no_further_and_its_people_are_kept() {
    let db = TestDb::new().await;
    // A deposit-first job offer no spam pattern catches.
    let job = item(&db, "deposit-job", Some(DEPOSIT_JOB)).await;
    let claude = FakeClaude::start(vec![reply(&scam_answer())]).await;
    run(&db, &config_v5("v5-flagged", &claude), &FakeClock::at(soak_now())).await;

    assert_eq!(state(&db, job).await, "flagged");
    let category: String =
        sqlx::query_scalar("SELECT category FROM pipeline.understandings WHERE raw_item_id = $1")
            .bind(job)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(category, "flagged/scam");
    let (people, contacts) = private_rows(&db).await;
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].3, "scammer_suspect");
    assert_eq!(contacts[0].3, "+84900000023");
}

#[tokio::test]
async fn a_published_item_the_llm_flags_on_a_replay_leaves_its_story_and_clients_see_it_removed() {
    let db = TestDb::new().await;
    let news = item(&db, "", None).await;
    let mut flagged = news_answer();
    flagged["group"] = serde_json::json!("flagged");
    flagged["category"] = serde_json::json!("flagged/spam");
    flagged["mentions"] = serde_json::json!([]);
    let claude = claude_in_turn(vec![news_answer(), flagged]).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = run(&db, &config_v5("v5-reflag", &claude), &clock).await;
    assert_eq!(state(&db, news).await, "published");
    let story: i64 =
        sqlx::query_scalar("SELECT story_id FROM pipeline.published_items WHERE raw_item_id = $1")
            .bind(news)
            .fetch_one(&db.admin)
            .await
            .unwrap();

    // A comment comes in after the answer: the item is understood again, and flagged.
    attach_comment(
        &db,
        news,
        "Bài này là quảng cáo",
        soak_now() + chrono::Duration::minutes(30),
    )
    .await;
    clock.advance(chrono::Duration::hours(1));
    replay_understand(&pipeline, &db, &clock).await;

    assert_eq!(claude.sent().len(), 2);
    assert_eq!(state(&db, news).await, "flagged");
    assert_eq!(db.count("SELECT count(*) FROM pipeline.published_items").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.story_items").await, 0);
    let changes: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM pipeline.story_changes WHERE story_id = $1 ORDER BY id")
            .bind(story)
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(changes.last().map(String::as_str), Some("removed"), "{changes:?}");
}

#[tokio::test]
async fn a_copy_of_an_item_the_llm_flagged_is_flagged_too_without_a_call() {
    let db = TestDb::new().await;
    let job = item(&db, "deposit-job", Some(DEPOSIT_JOB)).await;
    let copy = item(
        &db,
        "deposit-job-again",
        Some(&format!("{DEPOSIT_JOB}. Ai cần thì gọi nhé")),
    )
    .await;
    let claude = claude_in_turn(vec![scam_answer()]).await;
    run(&db, &config_v5("v5-copy", &claude), &FakeClock::at(soak_now())).await;

    assert_eq!(claude.sent().len(), 1);
    assert_eq!(state(&db, job).await, "flagged");
    assert_eq!(state(&db, copy).await, "flagged");
    let (category, decided_by): (String, String) =
        sqlx::query_as("SELECT category, decided_by FROM pipeline.understandings WHERE raw_item_id = $1")
            .bind(copy)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(category, "flagged/scam");
    assert!(
        decided_by.starts_with(&format!("dedupe:copy-of:{job}@")),
        "{decided_by}"
    );
    // Sent back to the duplicate detector when its original was flagged (if it was its
    // copy by then): the log names the stage that flagged it.
    let reasons: Vec<String> = sqlx::query_scalar("SELECT reason FROM pipeline.replays")
        .fetch_all(&db.admin)
        .await
        .unwrap();
    for reason in &reasons {
        assert_eq!(reason, &format!("understand: its original {job} was flagged"));
    }
}

#[tokio::test]
async fn an_item_the_gate_flagged_stays_flagged_through_replays_from_dedupe_and_understand() {
    let db = TestDb::new().await;
    // A job lure a spam pattern (easy_money) catches.
    let lure = item(
        &db,
        "job-lure",
        Some("Tuyển cộng tác viên việc nhẹ lương cao ở Thành phố Hồ Chí Minh, làm tại nhà. Liên hệ Zalo 0900 000 005"),
    )
    .await;
    let claude = FakeClaude::start(vec![]).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = run(&db, &config_v5("v5-gate-flagged", &claude), &clock).await;
    assert_eq!(state(&db, lure).await, "flagged");

    replay_understand(&pipeline, &db, &clock).await;
    assert_eq!(state(&db, lure).await, "flagged");
    let range = observe_pipeline::replay::ReplayRange {
        stage: "dedupe",
        source_id: None,
        since: soak_now() - chrono::Duration::days(30),
        until: None,
        reason: "test",
        selection: None,
    };
    observe_pipeline::replay::replay(&pipeline, &db.pipeline, &range, &clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(state(&db, lure).await, "flagged");
    assert!(claude.sent().is_empty(), "no call for a flagged item");
    for sql in [
        "SELECT count(*) FROM pipeline.duplicate_links",
        "SELECT count(*) FROM pipeline.dedupe_fingerprints",
        "SELECT count(*) FROM pipeline.review_queue",
    ] {
        assert_eq!(db.count(sql).await, 0, "{sql}");
    }
    let decided_by: String =
        sqlx::query_scalar("SELECT decided_by FROM pipeline.understandings WHERE raw_item_id = $1")
            .bind(lure)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert!(decided_by.starts_with("gate:easy_money@"), "{decided_by}");
}

#[tokio::test]
async fn a_listing_answered_as_news_on_a_replay_loses_its_people_rows() {
    let db = TestDb::new().await;
    let room = item(&db, "room", Some(ROOM)).await;
    let mut news = room_answer();
    news["group"] = serde_json::json!("news");
    news["category"] = serde_json::json!("news/other");
    news["people"] = serde_json::json!([]);
    let claude = claude_in_turn(vec![room_answer(), news]).await;
    let clock = FakeClock::at(soak_now());
    let pipeline = run(&db, &config_v5("v5-to-news", &claude), &clock).await;
    assert_eq!(private_rows(&db).await.0.len(), 1);

    attach_comment(
        &db,
        room,
        "Phòng này còn không ạ",
        soak_now() + chrono::Duration::minutes(30),
    )
    .await;
    clock.advance(chrono::Duration::hours(1));
    replay_understand(&pipeline, &db, &clock).await;

    assert_eq!(claude.sent().len(), 2);
    let (people, contacts) = private_rows(&db).await;
    assert!(
        people.is_empty() && contacts.is_empty(),
        "{people:?} {contacts:?}"
    );
}

#[tokio::test]
async fn a_reviewer_answers_with_the_same_fields_on_the_masked_text() {
    let db = TestDb::new().await;
    let room = item_titled(
        &db,
        "room",
        Some("Phòng trọ trống Bình Thạnh, gọi 0900 000 021"),
        Some(ROOM),
    )
    .await;
    // No LLM: the item goes to a person.
    let clock = FakeClock::at(soak_now());
    let pipeline = run(&db, &common::scratch_config("v5-review"), &clock).await;
    let question = review::open(&db.pipeline, "understand", 10)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(question.raw_item_id, room);
    // The reviewer sees the masked text, like the LLM.
    let text = question.input["text"].as_str().unwrap();
    assert!(
        text.contains("Gọi chị Lan [số điện thoại 1] hoặc gửi thư về [email 1]"),
        "{text}"
    );
    assert!(!question.input.to_string().contains("0900"));
    // The title too, with the token the same number has in the text.
    assert_eq!(
        question.input["title"],
        "Phòng trọ trống Bình Thạnh, gọi [số điện thoại 1]"
    );

    let mut answer = room_answer();
    answer.as_object_mut().unwrap().remove("confidence");
    // Refused, nothing changed: a category outside its group, people missing, a token the
    // item lacks.
    let mut wrong_group = answer.clone();
    wrong_group["group"] = serde_json::json!("whats_on");
    let mut no_people = answer.clone();
    no_people.as_object_mut().unwrap().remove("people");
    let mut unknown = answer.clone();
    unknown["people"][0]["contacts"][1]["value"] = serde_json::json!("[email 2]");
    for (what, wrong) in [
        ("group", wrong_group),
        ("people", no_people),
        ("[email 2]", unknown),
    ] {
        let refused = review::answer(&db.pipeline, question.id, &wrong, "human:test", clock.now())
            .await
            .unwrap_err();
        assert!(refused.to_string().contains(what), "{what}: {refused}");
    }
    assert_eq!(state(&db, room).await, "in_review");

    review::answer(&db.pipeline, question.id, &answer, "human:test", clock.now())
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let category: String =
        sqlx::query_scalar("SELECT category FROM pipeline.understandings WHERE raw_item_id = $1")
            .bind(room)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(category, "classified/rental");
    let (people, contacts) = private_rows(&db).await;
    assert_eq!(
        people
            .iter()
            .map(|p| (p.2.as_str(), p.4.as_str(), p.5.as_str()))
            .collect::<Vec<_>>(),
        [("chị Lan", "review", "human:test")]
    );
    assert_eq!(
        contacts.iter().map(|c| c.3.as_str()).collect::<Vec<_>>(),
        ["phongtro.lan@example.vn", "+84900000021"]
    );
}

/// The room listing, asked about with no LLM: its open question.
async fn room_question(db: &TestDb, name: &str) -> (i64, Pipeline, review::Question) {
    let room = item(db, "room", Some(ROOM)).await;
    let pipeline = run(db, &common::scratch_config(name), &FakeClock::at(soak_now())).await;
    let question = review::open(&db.pipeline, "understand", 10)
        .await
        .unwrap()
        .remove(0);
    (room, pipeline, question)
}

#[tokio::test]
async fn a_contact_is_a_token_of_its_kind_and_a_near_miss_is_a_token_the_item_lacks() {
    let db = TestDb::new().await;
    let (room, pipeline, question) = room_question(&db, "v5-shapes").await;
    let clock = FakeClock::at(soak_now());
    let mut answer = room_answer();
    answer.as_object_mut().unwrap().remove("confidence");
    let with_contact = |index: usize, kind: &str, value: &str| {
        let mut a = answer.clone();
        // The landlord's phone (0), email (1), or (2) a contact added.
        let contacts = a["people"][0]["contacts"].as_array_mut().unwrap();
        contacts.truncate(index.max(2));
        let contact = serde_json::json!({"kind": kind, "value": value});
        if index < contacts.len() {
            contacts[index] = contact;
        } else {
            contacts.push(contact);
        }
        a
    };
    for (wrong, why) in [
        (with_contact(0, "phone", "[Số điện thoại 1]"), "not in the item"),
        (with_contact(0, "phone", "[so dien thoai 1]"), "not in the item"),
        (with_contact(0, "phone", "[số điện thoại]"), "not in the item"),
        (
            with_contact(0, "phone", "[email 1]"),
            "must be exactly a phone token",
        ),
        (
            with_contact(1, "email", "[số điện thoại 1]"),
            "must be exactly an email token",
        ),
        (with_contact(2, "zalo", "[email 1]"), "a phone token or a handle"),
        (
            with_contact(2, "url", "https://example.vn/[số điện thoại 1]"),
            "never a token",
        ),
        (with_contact(2, "phone", "[biển số 1]"), "never a contact"),
    ] {
        let refused = review::answer(&db.pipeline, question.id, &wrong, "human:test", clock.now())
            .await
            .unwrap_err();
        assert!(refused.to_string().contains(why), "{why}: {refused}");
    }

    // A Zalo contact is the phone's token, or a handle.
    let mut good = with_contact(2, "zalo", "[số điện thoại 1]");
    good["people"][0]["contacts"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"kind": "zalo", "value": "@PhongTroLan"}));
    review::answer(&db.pipeline, question.id, &good, "human:test", clock.now())
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let (_, contacts) = private_rows(&db).await;
    assert_eq!(
        contacts
            .iter()
            .map(|c| (c.0, c.2.as_str(), c.3.as_str()))
            .collect::<Vec<_>>(),
        [
            (room, "email", "phongtro.lan@example.vn"),
            (room, "phone", "+84900000021"),
            (room, "zalo", "+84900000021"),
            (room, "zalo", "phongtrolan"),
        ]
    );
}

#[tokio::test]
async fn a_reviewers_answer_whose_token_the_item_no_longer_has_is_asked_again() {
    let db = TestDb::new().await;
    let (room, pipeline, question) = room_question(&db, "v5-stale").await;
    let clock = FakeClock::at(soak_now());
    let mut answer = room_answer();
    answer.as_object_mut().unwrap().remove("confidence");
    review::answer(&db.pipeline, question.id, &answer, "human:test", clock.now())
        .await
        .unwrap();
    // Before the stage uses the answer, the item's text no longer has the phone (as a
    // normalizer replay with other rules would leave it).
    sqlx::query(
        "UPDATE pipeline.normalized_items SET display_text = replace(display_text, '0900 000 021', 'số cũ')
          WHERE raw_item_id = $1",
    )
    .bind(room)
    .execute(&db.admin)
    .await
    .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(state(&db, room).await, "in_review");
    let open = review::open(&db.pipeline, "understand", 10).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].reason, "invalid");
    let (people, contacts) = private_rows(&db).await;
    assert!(people.is_empty() && contacts.is_empty());
}

#[test]
fn an_understand_prompt_numbered_5_or_more_without_the_category_list_is_refused() {
    let dir = config_with_llm("v6-no-list", "http://127.0.0.1:9", 5.0, 0);
    let prompts = dir.join("prompts/understand");
    let v5 = std::fs::read_to_string(prompts.join("5.md")).unwrap();
    std::fs::write(prompts.join("6.md"), v5.replace("{{categories}}", "(the list)")).unwrap();
    let llm = dir.join("llm.yaml");
    let read = |prompt: &str| {
        let text = std::fs::read_to_string(&llm)
            .unwrap()
            .replace("prompt: '1'", &format!("prompt: '{prompt}'"));
        observe_pipeline::llm::LlmSettings::from_bytes(&llm, text.into_bytes())
    };

    // At load (and at every reload, which reads the file the same way): the LLM is off.
    let err = read("6").unwrap_err().to_string();
    assert!(err.contains("{{categories}}") && err.contains("6.md"), "{err}");
    let text = std::fs::read_to_string(&llm)
        .unwrap()
        .replace("prompt: '1'", "prompt: '6'");
    assert!(matches!(
        observe_pipeline::llm::LlmSettings::state(&llm, text.into_bytes()),
        observe_pipeline::llm::LlmState::Off(_)
    ));
    // Given on the command line (llm eval) too.
    let settings = read("5").unwrap();
    assert!(settings.lists_categories());
    assert!(settings.with_understand(None, None, Some("6")).is_err());
    // Older prompts need no list.
    assert!(!read("4").unwrap().lists_categories());
}
