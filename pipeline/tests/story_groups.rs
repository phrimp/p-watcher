//! Story assembly by group (docs/specs/categories.md, "Story assembly, lifetimes and
//! publishing", "Metrics and backfill"; implementation plan slice K.4), at the seams the
//! spec names: the whole pipeline from the inbox (answers from a local stand-in of the
//! Claude API giving `understand/5`'s shape) and the read model's views at a chosen time
//! (`pipeline.*_at`); the story assembler on real corpus items given their understanding.
//!
//! The listing and the exhibition are format items, as in `understand_groups.rs`: a real
//! soak row with its text replaced by a post of the kind the Threads trial brought in, on a
//! Threads source, with reserved numbers (+84 9000 000xx) and invented names. Real listings
//! carry personal data and stay in the local corpus.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::{DateTime, TimeZone, Utc};
use common::given::{self, AN_PHU, AN_PHU_POSTS, GOLDEN, Given};
use common::{Canned, FakeClaude, FakeClock, Recorded, TestDb, config_with_llm, message, soak_now};
use observe_pipeline::Pipeline;
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;

const DUC_NHUAN: &str = "tai-phuong-duc-nhuan-100261109115503285.htm";
const THREADS: &str = "threads.search.city";

/// A room listing with one ad signal (the phone), so the gate lets it through.
const ROOM: &str = "Phòng trọ trống ở phường Bình Thạnh, Sài Gòn: có máy lạnh, gác lửng, giờ giấc tự do. \
                    Gọi chị Lan 0900 000 021 hoặc gửi thư về PhongTro.Lan@example.vn";

/// An exhibition, something to go to with a time and a place.
const EXHIBITION: &str = "Triển lãm tranh sơn mài của các họa sĩ trẻ Sài Gòn mở cửa tự do tại Bảo tàng Mỹ \
                          thuật Thành phố Hồ Chí Minh, từ 9 giờ sáng nay, vào cửa miễn phí";

fn on(day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, day, hour, 0, 0).unwrap()
}

/// A post on the Threads search source: the real Đức Nhuận soak row with `text` instead,
/// under its own id, posted (and fetched, and first seen) at `at`.
async fn post(db: &TestDb, name: &str, text: &str, at: DateTime<Utc>) -> i64 {
    post_seen(db, name, text, at, at).await
}

/// As [`post`], first seen (stored by ingestion) at `seen` rather than when posted.
async fn post_seen(db: &TestDb, name: &str, text: &str, at: DateTime<Utc>, seen: DateTime<Utc>) -> i64 {
    let path = common::corpus_dir().join("inbox/soak-20261109.jsonl");
    let mut row: serde_json::Value = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|r| r["url"].as_str().unwrap().ends_with(DUC_NHUAN))
        .unwrap();
    row["source_id"] = serde_json::json!(THREADS);
    row["external_id"] = serde_json::json!(name);
    row["url"] = serde_json::json!(format!("https://www.threads.com/@nguoidang/post/{name}"));
    row["title"] = serde_json::Value::Null;
    row["author_label"] = serde_json::Value::Null;
    row["text"] = serde_json::json!(text);
    row["content_hash"] = serde_json::json!(name);
    for field in ["published_at", "fetched_at"] {
        row[field] = serde_json::json!(at.to_rfc3339());
    }
    row["first_seen_at"] = serde_json::json!(seen.to_rfc3339());
    db.insert_raw_item(&row).await
}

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

fn exhibition_answer() -> serde_json::Value {
    serde_json::json!({
        "group": "whats_on",
        "category": "whats_on/event",
        "proposed_category": null,
        "summary": "Triển lãm tranh sơn mài của họa sĩ trẻ tại Bảo tàng Mỹ thuật TP.HCM, vào cửa miễn phí",
        "mentions": [{"place": "Bảo tàng Mỹ thuật Thành phố Hồ Chí Minh", "role": "site", "district": ""}],
        "status": "planned",
        "needs_location": false,
        "people": [],
        "confidence": 0.9
    })
}

fn reply(answer: &serde_json::Value) -> Canned {
    Canned::ok(message("claude-opus-5-5", &answer.to_string(), "end_turn"))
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

/// A config folder whose llm.yaml asks with `understand/5`.
fn config_v5(name: &str, claude: &FakeClaude) -> std::path::PathBuf {
    let dir = config_with_llm(name, &claude.url, 5.0, 2);
    let llm = dir.join("llm.yaml");
    let text = std::fs::read_to_string(&llm).unwrap();
    std::fs::write(&llm, text.replace("prompt: '1'", "prompt: '5'")).unwrap();
    dir
}

/// Takes in what the inbox holds and runs the pipeline until nothing is left to do.
/// As [`run`], with the clock moved to 10 minutes after `seen` (when the posts just added
/// were first seen): intake looks back only an hour before its previous run, as a worker
/// running alongside ingestion would.
async fn run_at(db: &TestDb, pipeline: &Pipeline, clock: &FakeClock, seen: DateTime<Utc>) {
    clock.advance(seen + chrono::Duration::minutes(10) - clock.now());
    run(db, pipeline, clock).await;
}

async fn run(db: &TestDb, pipeline: &Pipeline, clock: &FakeClock) {
    intake(&db.pipeline, clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
}

async fn state(db: &TestDb, id: i64) -> String {
    sqlx::query_scalar("SELECT state FROM pipeline.item_states WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

/// The stories live at `at`: id and group.
async fn live(db: &TestDb, at: DateTime<Utc>) -> Vec<(i64, String)> {
    sqlx::query_as(r#"SELECT story_id, "group" FROM pipeline.live_stories_at($1) ORDER BY story_id"#)
        .bind(at)
        .fetch_all(&db.admin)
        .await
        .unwrap()
}

async fn changes(db: &TestDb, story: i64) -> Vec<String> {
    sqlx::query_scalar("SELECT kind FROM pipeline.story_changes WHERE story_id = $1 ORDER BY id")
        .bind(story)
        .fetch_all(&db.admin)
        .await
        .unwrap()
}

#[tokio::test]
async fn two_reposts_of_a_room_listing_give_one_story_that_lives_three_days_after_the_second() {
    let db = TestDb::new().await;
    let claude = claude_in_turn(vec![room_answer()]).await;
    let pipeline = Pipeline::with_config(&config_v5("k4-repost", &claude)).unwrap();
    let clock = FakeClock::at(soak_now());

    // Posted on the 8th at 06:00, taken in and published; reposted on the 9th at 12:00.
    let first = post(&db, "phong-tro-1", ROOM, on(8, 6)).await;
    run_at(&db, &pipeline, &clock, on(8, 6)).await;
    assert_eq!(state(&db, first).await, "published");
    let repost = post(&db, "phong-tro-2", ROOM, on(9, 12)).await;
    run_at(&db, &pipeline, &clock, on(9, 12)).await;

    // The repost is the first post's copy: no second call, no second story.
    assert_eq!(state(&db, repost).await, "duplicate");
    assert_eq!(claude.sent().len(), 1);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 1);
    let (story, items, spread, last_seen, expires_at): (i64, i32, i32, DateTime<Utc>, DateTime<Utc>) =
        sqlx::query_as("SELECT id, items, spread, last_seen, expires_at FROM pipeline.stories")
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!((items, spread), (1, 1));
    // The repost is its last report: live until 3 days after it, the 12th at 12:00.
    assert_eq!((last_seen, expires_at), (on(9, 12), on(12, 12)));
    assert_eq!(live(&db, on(12, 11)).await, [(story, "classified".to_string())]);
    assert!(live(&db, on(12, 12)).await.is_empty());
    // Clients saw it new, then refreshed by the repost.
    assert_eq!(changes(&db, story).await, ["new", "updated"]);

    // The source's figures: of its 2 items, 1 understood, a classified (the repost is a copy).
    // (Days up to today's real date: wide enough to reach the items' 2026-11-08 and 09.)
    let figures = observe_pipeline::metrics::source_figures(&db.pipeline, 3650)
        .await
        .unwrap();
    let threads = figures.iter().find(|f| f.source_id == THREADS).unwrap();
    assert_eq!(
        (
            threads.items,
            threads.news,
            threads.whats_on,
            threads.classified,
            threads.flagged
        ),
        (2, 0, 0, 1, 0)
    );
}

#[tokio::test]
async fn an_exhibition_expires_a_day_after_its_start() {
    let db = TestDb::new().await;
    let claude = claude_in_turn(vec![exhibition_answer()]).await;
    let pipeline = Pipeline::with_config(&config_v5("k4-exhibition", &claude)).unwrap();
    let clock = FakeClock::at(soak_now());

    // Opening "from 9 this morning", posted on the 9th at 02:00 (09:00 in the city): the
    // answer gives no start, so the post's time is its start.
    let exhibition = post(&db, "trien-lam", EXHIBITION, on(9, 2)).await;
    run_at(&db, &pipeline, &clock, on(9, 2)).await;
    assert_eq!(state(&db, exhibition).await, "published");
    // Reposted that evening at 20:00: its last report, but the start doesn't move (a
    // listing's rule would keep it until 20:00 on the 10th).
    let repost = post(&db, "trien-lam-2", EXHIBITION, on(9, 20)).await;
    run_at(&db, &pipeline, &clock, on(9, 20)).await;
    assert_eq!(state(&db, repost).await, "duplicate");
    assert_eq!(claude.sent().len(), 1);

    let live_then = live(&db, on(10, 1)).await;
    assert_eq!(live_then.len(), 1);
    assert_eq!(live_then[0].1, "whats_on");
    assert!(
        live(&db, on(10, 2)).await.is_empty(),
        "expired 24 h after its start, whatever its repost"
    );
}

#[tokio::test]
async fn a_room_reposted_every_day_or_two_stays_one_story() {
    let db = TestDb::new().await;
    let claude = claude_in_turn(vec![room_answer()]).await;
    let pipeline = Pipeline::with_config(&config_v5("k4-daily", &claude)).unwrap();
    let clock = FakeClock::at(soak_now());

    // Day 0 (the 6th, 06:00), day 2 (the 8th, 06:00), day 3.1 (the 9th, 08:24): the last is
    // past the duplicate detector's 72 h from the first post, but within them from the
    // day-2 repost.
    let first = post(&db, "phong-tro-a", ROOM, on(6, 6)).await;
    run_at(&db, &pipeline, &clock, on(6, 6)).await;
    let second = post(&db, "phong-tro-b", ROOM, on(8, 6)).await;
    run_at(&db, &pipeline, &clock, on(8, 6)).await;
    let third_at = on(9, 8) + chrono::Duration::minutes(24);
    let third = post(&db, "phong-tro-c", ROOM, third_at).await;
    run_at(&db, &pipeline, &clock, third_at).await;

    assert_eq!(state(&db, first).await, "published");
    assert_eq!(state(&db, second).await, "duplicate");
    assert_eq!(state(&db, third).await, "duplicate");
    assert_eq!(claude.sent().len(), 1);
    let stories: Vec<(i32, i32, DateTime<Utc>)> =
        sqlx::query_as("SELECT items, spread, expires_at FROM pipeline.stories")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(stories, [(1, 2, third_at + chrono::Duration::hours(72))]);
}

/// A replay from the duplicate detector of the item first seen at `at` only.
async fn replay_dedupe_at(pipeline: &Pipeline, db: &TestDb, clock: &FakeClock, at: DateTime<Utc>) {
    let range = observe_pipeline::replay::ReplayRange {
        stage: "dedupe",
        source_id: Some(THREADS),
        since: at,
        until: Some(at + chrono::Duration::minutes(1)),
        reason: "test",
        selection: None,
    };
    observe_pipeline::replay::replay(pipeline, &db.pipeline, &range, clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
}

/// The story an item is published in.
async fn published_story(db: &TestDb, id: i64) -> i64 {
    sqlx::query_scalar("SELECT story_id FROM pipeline.published_items WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

/// The room with a line added: still its copy (well over the 0.7 threshold).
const ROOM_DEPOSIT: &str = "Phòng trọ trống ở phường Bình Thạnh, Sài Gòn: có máy lạnh, gác lửng, giờ giấc tự do. \
                            Gọi chị Lan 0900 000 021 hoặc gửi thư về PhongTro.Lan@example.vn. Cọc trước 500 nghìn";

/// A published listing X, and an earlier post O of the same text that ingestion committed
/// after it (so X was assembled as an original), understood with `o_answer`.
async fn listing_and_its_earlier_twin(
    db: &TestDb,
    name: &str,
    o_answer: serde_json::Value,
) -> (Pipeline, FakeClock, i64, i64) {
    let o_marker = "Cọc trước";
    let room = room_answer();
    let claude = FakeClaude::serve(std::sync::Arc::new(move |(_, body): &Recorded| {
        let user = body["messages"][0]["content"].as_str().unwrap_or("");
        reply(if user.contains(o_marker) { &o_answer } else { &room })
    }))
    .await;
    let pipeline = Pipeline::with_config(&config_v5(name, &claude)).unwrap();
    let clock = FakeClock::at(soak_now());
    let x = post(db, "phong-tro-x", ROOM, on(9, 6)).await;
    run_at(db, &pipeline, &clock, on(9, 6)).await;
    assert_eq!(state(db, x).await, "published");
    // Posted the day before, first seen half an hour before X but committed after it
    // (within intake's hour of margin).
    let o = post_seen(
        db,
        "phong-tro-o",
        ROOM_DEPOSIT,
        on(8, 6),
        on(9, 5) + chrono::Duration::minutes(30),
    )
    .await;
    run(db, &pipeline, &clock).await;
    (pipeline, clock, x, o)
}

#[tokio::test]
async fn a_published_listing_found_on_a_replay_to_copy_a_flagged_post_is_withdrawn() {
    let db = TestDb::new().await;
    let mut scam = room_answer();
    scam["group"] = serde_json::json!("flagged");
    scam["category"] = serde_json::json!("flagged/scam");
    scam["people"][0]["role"] = serde_json::json!("scammer_suspect");
    let (pipeline, clock, x, o) = listing_and_its_earlier_twin(&db, "k4-copy-flagged", scam).await;
    assert_eq!(state(&db, o).await, "flagged");
    let story = published_story(&db, x).await;

    replay_dedupe_at(&pipeline, &db, &clock, on(9, 6)).await;

    assert_eq!(state(&db, x).await, "flagged", "a copy of a flagged post");
    assert_eq!(db.count("SELECT count(*) FROM pipeline.published_items").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 0);
    assert_eq!(changes(&db, story).await, ["new", "removed"]);
    assert!(live(&db, on(10, 6)).await.is_empty());
}

#[tokio::test]
async fn a_published_listing_found_on_a_replay_to_copy_an_earlier_post_leaves_its_story() {
    let db = TestDb::new().await;
    let (pipeline, clock, x, o) = listing_and_its_earlier_twin(&db, "k4-copy", room_answer()).await;
    assert_eq!(state(&db, o).await, "published");
    let (x_story, o_story) = (published_story(&db, x).await, published_story(&db, o).await);
    assert_ne!(x_story, o_story);

    replay_dedupe_at(&pipeline, &db, &clock, on(9, 6)).await;

    assert_eq!(state(&db, x).await, "duplicate");
    assert_eq!(changes(&db, x_story).await, ["new", "removed"]);
    // One story left, O's, refreshed by its repost X: live until 3 days after it.
    assert_eq!(live(&db, on(12, 5)).await, [(o_story, "classified".to_string())]);
    assert_eq!(changes(&db, o_story).await, ["new", "updated"]);
}

#[tokio::test]
async fn a_listing_moved_to_flagged_on_a_replay_is_withdrawn() {
    let db = TestDb::new().await;
    let mut scam = room_answer();
    scam["group"] = serde_json::json!("flagged");
    scam["category"] = serde_json::json!("flagged/scam");
    scam["people"][0]["role"] = serde_json::json!("scammer_suspect");
    let claude = claude_in_turn(vec![room_answer(), scam]).await;
    let pipeline = Pipeline::with_config(&config_v5("k4-to-flagged", &claude)).unwrap();
    let clock = FakeClock::at(soak_now());
    let room = post(&db, "phong-tro", ROOM, on(9, 6)).await;
    run(&db, &pipeline, &clock).await;
    let story: i64 =
        sqlx::query_scalar("SELECT story_id FROM pipeline.published_items WHERE raw_item_id = $1")
            .bind(room)
            .fetch_one(&db.admin)
            .await
            .unwrap();

    // A comment says the deposit was a trap; understood again, the listing is a scam.
    let mut row: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(r) FROM ingest.raw_items r WHERE id = $1")
            .bind(room)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    row["parent_external_id"] = row["external_id"].clone();
    row["external_id"] = serde_json::json!("binh-luan-1");
    row["url"] = serde_json::json!("https://www.threads.com/@nguoikhac/post/binh-luan-1");
    row["text"] = serde_json::json!("Cẩn thận, chỗ này bắt chuyển cọc trước rồi không cho xem phòng");
    row["content_hash"] = serde_json::json!("binh-luan-1");
    let comment = db.insert_raw_item(&row).await;
    sqlx::query(
        "INSERT INTO pipeline.item_contexts (raw_item_id, context_raw_item_id, kind, request_id, round, attached_at)
         VALUES ($1, $2, 'comment', 0, 0, $3)",
    )
    .bind(room)
    .bind(comment)
    .bind(soak_now() + chrono::Duration::minutes(30))
    .execute(&db.admin)
    .await
    .unwrap();
    clock.advance(chrono::Duration::hours(1));
    let range = observe_pipeline::replay::ReplayRange {
        stage: "understand",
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

    assert_eq!(state(&db, room).await, "flagged");
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.published_items").await, 0);
    assert_eq!(
        changes(&db, story).await.last().map(String::as_str),
        Some("removed")
    );
}

/// The stories of the An Phú posts 6 and 7 (one story when both are news: see
/// `assemble_stage.rs`) filed under these categories, with a same-story judge that always
/// says "same".
async fn an_phu_pair(name: &str, first: &str, second: &str) -> (Vec<Option<i64>>, usize) {
    let db = TestDb::new().await;
    let claude = given::claude_says("same").await;
    let config = given::config_with_same_story(name, &claude.url);
    let items = [
        Given::public(GOLDEN, AN_PHU_POSTS[6], first, AN_PHU),
        Given::public(GOLDEN, AN_PHU_POSTS[7], second, AN_PHU),
    ];
    let ids = given::assemble(&db, &given::soak_clock(), &given::pipeline(&config), &items).await;
    (given::stories_of(&db, &ids).await, claude.sent().len())
}

#[tokio::test]
async fn a_classified_never_joins_a_news_story_nor_takes_a_news_item_or_another_listing() {
    for (first, second) in [
        ("news/infrastructure", "classified/service"),
        ("classified/service", "news/infrastructure"),
        ("classified/service", "classified/service"),
    ] {
        let (stories, asked) = an_phu_pair("k4-apart", first, second).await;
        assert!(
            stories[0].is_some() && stories[1].is_some(),
            "{first}, {second}: {stories:?}"
        );
        assert_ne!(stories[0], stories[1], "{first}, {second}");
        assert_eq!(asked, 0, "{first}, {second}: nothing to judge");
    }
    // The control: both news, one story.
    let (stories, _) = an_phu_pair("k4-news", "news/infrastructure", "news/infrastructure").await;
    assert_eq!(stories[0], stories[1]);
}
