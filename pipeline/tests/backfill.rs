//! The categories backfill (docs/specs/categories.md, "Metrics and backfill"; implementation
//! plan slice K.5) at the `pipeline-ops` seam: its dry run (counts and estimated cost) and its
//! run (the three parts sent as batch replays through the Message Batches API stand-in,
//! common::FakeClaude, then collected by `batch collect`). Rows read back: item states,
//! `pipeline.understandings`, stories and `pipeline.llm_batches`.
//!
//! The preconditions test needs no database; the others do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::given;
use observe_pipeline::Pipeline;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Duration;
use common::{
    Canned, FakeClaude, FakeClock, Recorded, TestDb, config_with_llm, message, scratch_config, soak_now,
};
use observe_pipeline::backfill::{self, Backfill, BackfillError, Options, Selection, Unmet};
use observe_pipeline::batch::{self, Collected, Submitted};
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;
use observe_pipeline::llm::ClaudeClient;
use observe_pipeline::quality::Gate;
use observe_pipeline::review;

/// llm.yaml with understand/5 and a batch section, and quality.yaml with the ad quarantine
/// off: every precondition met.
fn ready_config(name: &str, api_url: &str) -> std::path::PathBuf {
    let dir = config_with_llm(name, api_url, 5.0, 0);
    let llm = dir.join("llm.yaml");
    let text = std::fs::read_to_string(&llm).unwrap();
    std::fs::write(
        &llm,
        format!(
            "{}batch: {{price_share: 0.5}}\n",
            text.replace("prompt: '1'", "prompt: '5'")
        ),
    )
    .unwrap();
    let quality = dir.join("quality.yaml");
    let text = std::fs::read_to_string(&quality).unwrap();
    std::fs::write(
        &quality,
        text.replace("  quarantine: true\n", "  quarantine: false\n"),
    )
    .unwrap();
    dir
}

fn unmet(config: &std::path::Path) -> Vec<Unmet> {
    backfill::unmet(
        &backfill::read_llm(&config.join("llm.yaml")),
        &Gate::from_file(&config.join("quality.yaml")).unwrap(),
    )
}

#[test]
fn the_backfill_names_every_precondition_it_lacks() {
    // As the repo stands: understand/1 here (understand/4 live), no batch section, ad
    // quarantined.
    let today = config_with_llm("backfill-today", "http://127.0.0.1:9", 5.0, 0);
    assert_eq!(
        unmet(&today),
        vec![
            Unmet::NotUnderstand5 {
                prompt_version: "understand/1".into()
            },
            Unmet::NoBatchSection,
            Unmet::GateQuarantinesAds,
        ]
    );

    // No llm.yaml at all: the LLM is off, and the gate is still checked.
    let none = scratch_config("backfill-no-llm");
    let off = unmet(&none);
    assert!(
        matches!(off.as_slice(), [Unmet::LlmOff(_), Unmet::GateQuarantinesAds]),
        "{off:?}"
    );

    // Switched off in llm.yaml: off, whatever else it says.
    let disabled = ready_config("backfill-disabled", "http://127.0.0.1:9");
    let llm = disabled.join("llm.yaml");
    let text = std::fs::read_to_string(&llm).unwrap();
    std::fs::write(&llm, text.replace("enabled: true", "enabled: false")).unwrap();
    assert!(matches!(unmet(&disabled).as_slice(), [Unmet::LlmOff(_)]));

    let ready = ready_config("backfill-ready", "http://127.0.0.1:9");
    assert_eq!(unmet(&ready), vec![]);
    // Each one says what to change.
    assert!(Unmet::GateQuarantinesAds.to_string().contains("ad.quarantine"));
    assert!(
        Unmet::NotUnderstand5 {
            prompt_version: "understand/4".into()
        }
        .to_string()
        .contains("prompt: '5'")
    );
}

const DUC_NHUAN: &str = "tai-phuong-duc-nhuan-100261109115503285.htm";

/// A sale post with two ad signals (sale, price) and a city hint: quarantined for `ad`
/// alone while the gate quarantines ads. Format item, in the style of the 2026-11-03 search
/// results (tests/cases/quality.yaml, "two signals make an ad").
const SALE: &str = "Cần bán xe máy Vision 2020 chính chủ ở Bình Thạnh, Sài Gòn, giá 18tr, xe đẹp đi kỹ";
/// Two signals and too short: quarantined for `too_short` as well, so not the backfill's.
const SHORT_SALE: &str = "Cần bán 18tr";
/// News the LLM files under news/traffic: none of the backfill's.
const FLOOD: &str = "Ngập nước trên đường Nguyễn Hữu Cảnh ở Sài Gòn sáng nay, xe cộ di chuyển rất khó khăn";
/// A room listing with one ad signal (the phone): accepted, then answered by a person.
const ROOM: &str = "Phòng trọ trống ở phường Bình Thạnh, Sài Gòn: có máy lạnh, gác lửng, giờ giấc tự do. \
                    Gọi chị Lan 0900 000 021";

/// The real Đức Nhuận soak row, or (with `text`) a copy of it with that text instead, under
/// its own id, first seen `days_ago` days before the soak row was.
async fn item(db: &TestDb, name: &str, text: Option<&str>, days_ago: i64) -> i64 {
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
        row["title"] = serde_json::Value::Null;
        row["text"] = serde_json::json!(text);
        row["content_hash"] = serde_json::json!(name);
    }
    if days_ago > 0 {
        let first: chrono::DateTime<chrono::Utc> =
            serde_json::from_value(row["first_seen_at"].clone()).unwrap();
        row["first_seen_at"] = serde_json::json!(first - Duration::days(days_ago));
    }
    db.insert_raw_item(&row).await
}

fn answer(fields: serde_json::Value) -> String {
    fields.to_string()
}

/// `understand/1`'s answers (the live prompt before the backfill; understand/4 in
/// production): bare ids. The room is unsure, so it goes to a person.
fn v1_answer(user: &str) -> Option<String> {
    let (category, summary, place, confidence) = if user.contains("Đức Nhuận") {
        (
            "other",
            "Chủ tịch HĐND TP.HCM trao Huy hiệu Đảng tại phường Đức Nhuận",
            "phường Đức Nhuận",
            0.9,
        )
    } else if user.contains("Nguyễn Hữu Cảnh") {
        (
            "traffic",
            "Ngập nước trên đường Nguyễn Hữu Cảnh, xe cộ di chuyển khó khăn",
            "đường Nguyễn Hữu Cảnh",
            0.9,
        )
    } else if user.contains("Phòng trọ") {
        (
            "other",
            "Phòng trọ cho thuê ở phường Bình Thạnh",
            "phường Bình Thạnh",
            0.4,
        )
    } else {
        return None;
    };
    Some(answer(serde_json::json!({
        "category": category, "summary": summary,
        "mentions": [{"place": place, "role": "area", "district": ""}],
        "status": "info", "needs_location": false, "confidence": confidence
    })))
}

/// `understand/5`'s answers, given in the batches.
fn v5_answer(user: &str) -> Option<String> {
    if user.contains("Vision 2020") {
        Some(answer(serde_json::json!({
            "group": "classified", "category": "classified/for_sale", "proposed_category": null,
            "summary": "Xe máy Vision 2020 bán giá 18 triệu ở Bình Thạnh",
            "mentions": [{"place": "Bình Thạnh", "role": "area", "district": ""}],
            "status": "info", "needs_location": false, "people": [], "confidence": 0.9
        })))
    } else if user.contains("Đức Nhuận") {
        // Still news/other under understand/5: a re-run must leave it alone.
        Some(answer(serde_json::json!({
            "group": "news", "category": "news/other", "proposed_category": null,
            "summary": "Chủ tịch HĐND TP.HCM trao Huy hiệu Đảng tại phường Đức Nhuận",
            "mentions": [{"place": "phường Đức Nhuận", "role": "area", "district": ""}],
            "status": "info", "needs_location": false, "people": [], "confidence": 0.9
        })))
    } else {
        None
    }
}

/// The Claude API stand-in for both prompts: live Messages calls answered with
/// `understand/1`'s answers (and counted), batches (`msgbatch_1`, `msgbatch_2`, …) ended at
/// once and answered with `understand/5`'s.
struct Fake {
    claude: FakeClaude,
    live_calls: Arc<AtomicUsize>,
    /// The batch creation (1, 2, …) answered with a 500; 0: none.
    fail_create: Arc<AtomicUsize>,
}

/// One batch's requests: each one's custom id and item block.
type Asked = Vec<(String, String)>;

async fn fake() -> Fake {
    let live_calls = Arc::new(AtomicUsize::new(0));
    let batches: Arc<Mutex<Vec<Asked>>> = Arc::new(Mutex::new(Vec::new()));
    let live = live_calls.clone();
    let fail_create = Arc::new(AtomicUsize::new(0));
    let creates = Arc::new(AtomicUsize::new(0));
    let fail_at = fail_create.clone();
    let claude = FakeClaude::serve(Arc::new(move |(headers, body): &Recorded| {
        let line = headers.iter().find(|(k, _)| k == "@line").unwrap().1.clone();
        let mut words = line.split_whitespace();
        let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let path = path.split('?').next().unwrap_or("");
        if method == "POST" && path == "/v1/messages" {
            live.fetch_add(1, Ordering::SeqCst);
            let user = body["messages"][0]["content"].as_str().unwrap_or("");
            return v1_answer(user).map_or_else(
                || Canned::status(500, vec![]),
                |text| Canned::ok(message("claude-opus-5-5", &text, "end_turn")),
            );
        }
        if method == "POST" && path == "/v1/messages/batches" {
            if creates.fetch_add(1, Ordering::SeqCst) + 1 == fail_at.load(Ordering::SeqCst) {
                return Canned::status(500, vec![]);
            }
            let mut batches = batches.lock().unwrap();
            batches.push(
                body["requests"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| {
                        (
                            r["custom_id"].as_str().unwrap().to_string(),
                            r["params"]["messages"][0]["content"]
                                .as_str()
                                .unwrap()
                                .to_string(),
                        )
                    })
                    .collect(),
            );
            let id = format!("msgbatch_{}", batches.len());
            return Canned::ok(serde_json::json!({"id": id, "processing_status": "in_progress"}));
        }
        let Some(rest) = path.strip_prefix("/v1/messages/batches/msgbatch_") else {
            return Canned::status(404, vec![]);
        };
        let (n, results) = match rest.split_once('/') {
            Some((n, "results")) => (n, true),
            _ => (rest, false),
        };
        let id = format!("msgbatch_{n}");
        if !results {
            return Canned::ok(serde_json::json!({"id": id, "processing_status": "ended"}));
        }
        let index: usize = n.parse().unwrap();
        let lines: Vec<String> = batches.lock().unwrap()[index - 1]
            .iter()
            .map(|(custom_id, user)| {
                let result = match v5_answer(user) {
                    Some(text) => serde_json::json!({"type": "succeeded",
                        "message": message("claude-opus-5-5", &text, "end_turn")}),
                    None => serde_json::json!({"type": "errored", "error": {"type": "error",
                        "error": {"type": "api_error", "message": "no canned answer"}}}),
                };
                serde_json::json!({"custom_id": custom_id, "result": result}).to_string()
            })
            .collect();
        Canned::ok(serde_json::Value::String(lines.join("\n") + "\n"))
    }))
    .await;
    Fake {
        claude,
        live_calls,
        fail_create,
    }
}

struct Items {
    sale: i64,
    old_sale: i64,
    short_sale: i64,
    duc_nhuan: i64,
    flood: i64,
    room: i64,
}

/// The fortnight before the backfill, as the live pipeline left it with `understand/1` and
/// the gate quarantining ads: the sale posts quarantined (one 15 days before the others,
/// outside the backfill's 14), the Đức Nhuận item understood as news/other, the flood as
/// news/traffic, and the room answered by a person as a rental and then stamped as
/// assembled by a pipeline older than the groups' rules (`assemble-1`), as one built
/// before K.4 would have left it.
async fn before_the_backfill(db: &TestDb, fake: &Fake, clock: &FakeClock) -> Items {
    let items = Items {
        sale: item(db, "sale", Some(SALE), 0).await,
        old_sale: item(
            db,
            "old-sale",
            Some(SALE.replace("Vision 2020", "Wave 2019").as_str()),
            15,
        )
        .await,
        short_sale: item(db, "short-sale", Some(SHORT_SALE), 0).await,
        duc_nhuan: item(db, "duc-nhuan", None, 0).await,
        flood: item(db, "flood", Some(FLOOD), 0).await,
        room: item(db, "room", Some(ROOM), 0).await,
    };
    let live = config_with_llm("backfill-live", &fake.claude.url, 5.0, 0);
    let pipeline = Pipeline::with_config(&live).unwrap();
    intake(&db.pipeline, clock).await.unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    for id in [items.sale, items.old_sale, items.short_sale] {
        assert_eq!(given::item_state(db, id).await, "quarantined");
    }
    let question = review::open(&db.pipeline, "understand", 10)
        .await
        .unwrap()
        .remove(0);
    review::answer(
        &db.pipeline,
        question.id,
        &serde_json::json!({
            "group": "classified", "category": "classified/rental", "proposed_category": null,
            "summary": "Phòng trọ có máy lạnh, gác lửng cho thuê ở phường Bình Thạnh",
            "mentions": [{"place": "phường Bình Thạnh", "role": "area", "district": ""}],
            "status": "info", "needs_location": false,
            "people": [{"name": "chị Lan", "role": "landlord",
                        "contacts": [{"kind": "phone", "value": "[số điện thoại 1]"}]}]
        }),
        "human:test",
        clock.now(),
    )
    .await
    .unwrap();
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    for id in [items.duc_nhuan, items.flood, items.room] {
        assert_eq!(given::item_state(db, id).await, "published");
    }
    sqlx::query(
        "UPDATE pipeline.item_states SET stage_versions = stage_versions || '{\"assemble\": \"assemble-1+k1\"}'
          WHERE raw_item_id = $1",
    )
    .bind(items.room)
    .execute(&db.admin)
    .await
    .unwrap();
    assert_eq!(fake.live_calls.load(Ordering::SeqCst), 3);
    items
}

async fn understood(db: &TestDb, id: i64) -> (String, String) {
    sqlx::query_as("SELECT category, decided_by FROM pipeline.understandings WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

/// The group of the item's story, and how many items it has.
async fn story_of(db: &TestDb, id: i64) -> (String, i64) {
    sqlx::query_as(
        "SELECT pipeline.category_group(s.category), (SELECT count(*) FROM pipeline.story_items m WHERE m.story_id = s.id)
           FROM pipeline.story_items i JOIN pipeline.stories s ON s.id = i.story_id
          WHERE i.raw_item_id = $1",
    )
    .bind(id)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

fn all<'a>() -> Options<'a> {
    Options::default()
}

#[tokio::test]
async fn the_dry_run_counts_each_part_and_its_cost_whatever_the_preconditions_and_the_run_waits_for_them() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now() + Duration::hours(1));
    let fake = fake().await;
    before_the_backfill(&db, &fake, &clock).await;

    // As things stand (understand/1, no batch section, ads quarantined): the dry run counts
    // the questions as understand/5 would ask them.
    let today = Backfill::load(&config_with_llm("backfill-dry", &fake.claude.url, 5.0, 0)).unwrap();
    let plan = today.plan(&db.pipeline, &all(), clock.now()).await.unwrap();
    let parts: Vec<(Selection, usize, Option<usize>)> = plan
        .parts
        .iter()
        .map(|p| (p.selection, p.items, p.questions))
        .collect();
    assert_eq!(
        parts,
        vec![
            // The sale post; not the old one (15 days), nor the short one (too_short too).
            (Selection::AdOnly, 1, Some(1)),
            // The Đức Nhuận item; not the flood (news/traffic).
            (Selection::NewsOther, 1, Some(1)),
            // The room: a person's answer, so no question.
            (Selection::Regroup, 1, Some(0)),
        ]
    );
    assert_eq!(plan.counted_with.as_deref(), Some("understand/5"));
    assert_eq!(plan.unmet.len(), 3, "{:?}", plan.unmet);
    // The three live calls so far, each (120 × 4 + 80 × 20 + 2000 × 0.2) / 1e6 = 0.00248 US$,
    // all of understand/1: with no understand/5 call yet, their average × 1.5 = 0.00372 a
    // question. No batch section, so two questions at the live price.
    assert!(
        (plan.spent_today_usd - 0.00744).abs() < 1e-9,
        "{}",
        plan.spent_today_usd
    );
    let basis = plan.cost_basis.clone().unwrap();
    assert!(basis.from_older_prompts && basis.calls == 3, "{basis:?}");
    assert_eq!(basis.prompt_version, "understand/5");
    assert!((plan.estimate_usd().unwrap() - 0.00744).abs() < 1e-9, "{plan:?}");
    assert_eq!(plan.fits(), Some(true));
    let report = plan.to_string();
    assert!(report.contains("ad.quarantine"), "{report}");
    assert!(report.contains("older prompts"), "{report}");
    assert!(report.contains("prompt: '5'"), "{report}");

    // The run is refused, naming what is missing, and sends nothing.
    let refused = today
        .run(&db.pipeline, &ClaudeClient::new().unwrap(), &all(), &clock)
        .await;
    assert!(
        matches!(&refused, Err(BackfillError::Unmet(unmet)) if unmet.len() == 3),
        "{refused:?}"
    );
    assert!(refused.unwrap_err().to_string().contains("ad.quarantine"));

    // Ready, but today's cap can't take it: refused before any part is sent.
    let tight = ready_config("backfill-tight", &fake.claude.url);
    let llm = tight.join("llm.yaml");
    let text = std::fs::read_to_string(&llm).unwrap();
    std::fs::write(
        &llm,
        text.replace("daily_spend_cap_usd: 5", "daily_spend_cap_usd: 0.009"),
    )
    .unwrap();
    let tight = Backfill::load(&tight).unwrap();
    // At the batch price: 2 × 0.00372 × 0.5 = 0.00372, past 0.009 − 0.00744.
    let plan = tight.plan(&db.pipeline, &all(), clock.now()).await.unwrap();
    assert!((plan.estimate_usd().unwrap() - 0.00372).abs() < 1e-9, "{plan:?}");
    assert_eq!(plan.fits(), Some(false));
    let refused = tight
        .run(&db.pipeline, &ClaudeClient::new().unwrap(), &all(), &clock)
        .await;
    assert!(
        matches!(refused, Err(BackfillError::Budget { .. })),
        "{refused:?}"
    );

    assert!(
        fake.claude
            .sent()
            .iter()
            .all(|(h, _)| !h.iter().any(|(k, v)| k == "@line" && v.contains("batches")))
    );
    assert_eq!(db.count("SELECT count(*) FROM pipeline.llm_batches").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.replays").await, 0);
}

#[tokio::test]
async fn the_backfill_puts_the_fortnight_through_understand_5_and_the_groups_rules_in_batches() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now() + Duration::hours(1));
    let fake = fake().await;
    let items = before_the_backfill(&db, &fake, &clock).await;
    let config = ready_config("backfill-ready-run", &fake.claude.url);
    // quality.yaml edited since the sale post was quarantined: its signal `price` is now
    // `price_shorthand`. The question must carry the signals the gate gives now, as the
    // re-gated item will, or the batch's answer isn't found and the item is asked live.
    let quality = config.join("quality.yaml");
    let text = std::fs::read_to_string(&quality).unwrap();
    std::fs::write(
        &quality,
        text.replace("    - name: price\n", "    - name: price_shorthand\n"),
    )
    .unwrap();
    let backfill = Backfill::load(&config).unwrap();
    let client = ClaudeClient::new().unwrap();

    let sent = backfill.run(&db.pipeline, &client, &all(), &clock).await.unwrap();
    assert_eq!(
        sent.iter()
            .map(|s| (s.selection, s.submitted.clone()))
            .collect::<Vec<_>>(),
        vec![
            (
                Selection::AdOnly,
                Submitted::Sent {
                    batch_id: "msgbatch_1".into(),
                    requests: 1
                }
            ),
            (
                Selection::NewsOther,
                Submitted::Sent {
                    batch_id: "msgbatch_2".into(),
                    requests: 1
                }
            ),
            // No question: replayed from the duplicate detector at once.
            (Selection::Regroup, Submitted::Replayed { reset: 1 }),
        ]
    );
    // Sent again before collecting: refused, its items are in batches already.
    let again = backfill.run(&db.pipeline, &client, &all(), &clock).await;
    assert!(matches!(again, Err(BackfillError::Pending(2))), "{again:?}");
    let parts: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT id, stage, selection FROM pipeline.llm_batches ORDER BY id")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(
        parts,
        vec![
            ("msgbatch_1".into(), "gate".into(), Some("ad_only".into())),
            (
                "msgbatch_2".into(),
                "understand".into(),
                Some("news_other".into())
            ),
        ]
    );

    clock.advance(Duration::hours(2));
    let collected = batch::collect(
        &backfill.pipeline,
        &config.join("llm.yaml"),
        &db.pipeline,
        &client,
        &clock,
    )
    .await
    .unwrap();
    assert_eq!(
        collected,
        vec![
            Collected::Replayed {
                batch_id: "msgbatch_1".into(),
                answers: 1,
                reset: 1
            },
            Collected::Replayed {
                batch_id: "msgbatch_2".into(),
                answers: 1,
                reset: 1
            },
        ]
    );
    intake(&db.pipeline, &clock).await.unwrap();
    backfill
        .pipeline
        .run_until_idle(&db.pipeline, &clock)
        .await
        .unwrap();

    // No live call: every question was answered in a batch, at half the price.
    assert_eq!(fake.live_calls.load(Ordering::SeqCst), 3);
    let batch_cost: f64 =
        sqlx::query_scalar("SELECT sum(cost_usd) FROM pipeline.llm_calls WHERE task = 'understand-batch'")
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert!((batch_cost - 0.00248).abs() < 1e-9, "{batch_cost}");

    // The sale post: through the gate, understood as a listing, a story of its own.
    assert_eq!(given::item_state(&db, items.sale).await, "published");
    assert_eq!(
        understood(&db, items.sale).await,
        (
            "classified/for_sale".into(),
            "llm:claude-opus-5-5@understand/5".into()
        )
    );
    assert_eq!(story_of(&db, items.sale).await, ("classified".into(), 1));
    let signals: Vec<String> =
        sqlx::query_scalar("SELECT ad_signals FROM pipeline.quality_verdicts WHERE raw_item_id = $1")
            .bind(items.sale)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(signals, vec!["price_shorthand", "sale"]);
    // The Đức Nhuận item: asked again, and still news/other under understand/5.
    assert_eq!(
        understood(&db, items.duc_nhuan).await,
        ("news/other".into(), "llm:claude-opus-5-5@understand/5".into())
    );
    assert_eq!(story_of(&db, items.duc_nhuan).await.0, "news");
    // The room: the person's answer kept, assembled again under the groups' rules.
    assert_eq!(
        understood(&db, items.room).await,
        ("classified/rental".into(), "human:test".into())
    );
    let stamp: String = sqlx::query_scalar(
        "SELECT stage_versions->>'assemble' FROM pipeline.item_states WHERE raw_item_id = $1",
    )
    .bind(items.room)
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert!(stamp.starts_with("assemble-3+"), "{stamp}");
    assert_eq!(story_of(&db, items.room).await, ("classified".into(), 1));
    // Untouched: the flood (news/traffic, understand/1's answer), the old and the short sale.
    assert_eq!(
        understood(&db, items.flood).await,
        ("news/traffic".into(), "llm:claude-opus-5-5@understand/1".into())
    );
    assert_eq!(given::item_state(&db, items.old_sale).await, "quarantined");
    assert_eq!(given::item_state(&db, items.short_sale).await, "quarantined");
    // Each part logged as one.
    let replays: Vec<(String, Option<String>, i64)> =
        sqlx::query_as("SELECT stage, selection, items FROM pipeline.replays ORDER BY id")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(
        replays,
        vec![
            ("dedupe".into(), Some("regroup".into()), 1),
            ("gate".into(), Some("ad_only".into()), 1),
            ("understand".into(), Some("news_other".into()), 1),
        ]
    );
    // Done: a dry run now finds nothing left to do (the Đức Nhuận item is news/other, but
    // by understand/5's answer: a re-run would only reuse it).
    let plan = backfill.plan(&db.pipeline, &all(), clock.now()).await.unwrap();
    assert!(plan.parts.iter().all(|p| p.items == 0), "{plan:?}");
}

#[tokio::test]
async fn the_parts_the_source_and_the_start_narrow_the_backfill() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now() + Duration::hours(1));
    let fake = fake().await;
    let items = before_the_backfill(&db, &fake, &clock).await;
    let backfill = Backfill::load(&ready_config("backfill-narrow", &fake.claude.url)).unwrap();
    let counts = |plan: &backfill::Plan| -> Vec<(Selection, usize)> {
        plan.parts.iter().map(|p| (p.selection, p.items)).collect()
    };

    let one = [Selection::NewsOther];
    let plan = backfill
        .plan(&db.pipeline, &Options { parts: &one, ..all() }, clock.now())
        .await
        .unwrap();
    assert_eq!(counts(&plan), vec![(Selection::NewsOther, 1)]);

    let source: String = sqlx::query_scalar("SELECT source_id FROM ingest.raw_items WHERE id = $1")
        .bind(items.sale)
        .fetch_one(&db.admin)
        .await
        .unwrap();
    let plan = backfill
        .plan(
            &db.pipeline,
            &Options {
                source_id: Some(&source),
                ..all()
            },
            clock.now(),
        )
        .await
        .unwrap();
    assert_eq!(
        counts(&plan),
        vec![
            (Selection::AdOnly, 1),
            (Selection::NewsOther, 1),
            (Selection::Regroup, 1)
        ]
    );
    let plan = backfill
        .plan(
            &db.pipeline,
            &Options {
                source_id: Some("no.such.source"),
                ..all()
            },
            clock.now(),
        )
        .await
        .unwrap();
    assert!(plan.parts.iter().all(|p| p.items == 0), "{plan:?}");

    // An earlier start (a run split over days keeps the first day's): the older sale post too.
    let since = Some(clock.now() - Duration::days(20));
    let plan = backfill
        .plan(&db.pipeline, &Options { since, ..all() }, clock.now())
        .await
        .unwrap();
    assert_eq!(
        plan.parts[0],
        backfill::PartPlan {
            selection: Selection::AdOnly,
            items: 2,
            questions: Some(2),
            waiting: 0
        }
    );
}

#[tokio::test]
async fn with_no_live_call_to_go_by_the_run_is_refused_and_sends_nothing() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now() + Duration::hours(1));
    let fake = fake().await;
    before_the_backfill(&db, &fake, &clock).await;
    sqlx::query("DELETE FROM pipeline.llm_calls")
        .execute(&db.admin)
        .await
        .unwrap();
    let backfill = Backfill::load(&ready_config("backfill-no-basis", &fake.claude.url)).unwrap();

    let plan = backfill.plan(&db.pipeline, &all(), clock.now()).await.unwrap();
    assert_eq!(plan.cost_basis, None);
    assert_eq!(plan.estimate_usd(), None);
    assert!(plan.to_string().contains("the run is refused"), "{plan}");
    let refused = backfill
        .run(&db.pipeline, &ClaudeClient::new().unwrap(), &all(), &clock)
        .await;
    assert!(
        matches!(refused, Err(BackfillError::NoCostBasis(2))),
        "{refused:?}"
    );
    assert_eq!(db.count("SELECT count(*) FROM pipeline.llm_batches").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.replays").await, 0);
}

#[tokio::test]
async fn a_part_that_fails_names_the_parts_sent_before_it_and_a_rerun_of_the_rest_sends_them() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now() + Duration::hours(1));
    let fake = fake().await;
    before_the_backfill(&db, &fake, &clock).await;
    let backfill = Backfill::load(&ready_config("backfill-part-fails", &fake.claude.url)).unwrap();
    let client = ClaudeClient::new().unwrap();
    fake.fail_create.store(2, Ordering::SeqCst);

    let failed = backfill.run(&db.pipeline, &client, &all(), &clock).await;
    match &failed {
        Err(BackfillError::Part { selection, sent, .. }) => {
            assert_eq!(*selection, Selection::NewsOther);
            assert_eq!(
                sent,
                &vec!["ad_only: batch msgbatch_1 sent with 1 questions".to_string()]
            );
        }
        other => panic!("{other:?}"),
    }
    // regroup wasn't reached: nothing replayed.
    assert_eq!(db.count("SELECT count(*) FROM pipeline.replays").await, 0);

    // The runbook: run again with --part for the parts not sent.
    let rest = [Selection::NewsOther, Selection::Regroup];
    let sent = backfill
        .run(
            &db.pipeline,
            &client,
            &Options {
                parts: &rest,
                ..all()
            },
            &clock,
        )
        .await
        .unwrap();
    assert_eq!(
        sent.iter()
            .map(|s| (s.selection, s.submitted.clone()))
            .collect::<Vec<_>>(),
        vec![
            (
                Selection::NewsOther,
                Submitted::Sent {
                    batch_id: "msgbatch_2".into(),
                    requests: 1
                }
            ),
            (Selection::Regroup, Submitted::Replayed { reset: 1 }),
        ]
    );
}

/// A plan as the dry run would give it: one part with `questions` questions, a cost basis
/// of 0.004 US$ a question, at half price, 1 US$ spent of a 5 US$ cap.
fn plan_of(questions: usize) -> backfill::Plan {
    let now = soak_now();
    backfill::Plan {
        since: now - Duration::days(backfill::DAYS),
        until: now,
        source_id: None,
        parts: vec![backfill::PartPlan {
            selection: Selection::NewsOther,
            items: questions,
            questions: Some(questions),
            waiting: 0,
        }],
        unmet: vec![],
        counted_with: Some("understand/5".into()),
        not_counted: None,
        cost_basis: Some(observe_pipeline::batch::CostBasis {
            per_question_usd: 0.004,
            prompt_version: "understand/5".into(),
            calls: 200,
            from_older_prompts: false,
        }),
        price_share: 0.5,
        spent_today_usd: 1.0,
        cap_usd: Some(5.0),
    }
}

#[test]
fn a_plan_is_refused_past_one_batch_without_a_cost_basis_past_the_cap_or_with_items_waiting() {
    // 1000 × 0.004 × 0.5 = 2 US$: fits within the 4 left.
    assert!(plan_of(1000).refusal().is_none());

    let too_many = plan_of(observe_pipeline::batch::MAX_REQUESTS + 1);
    assert!(
        matches!(too_many.refusal(), Some(BackfillError::TooMany(n)) if n == observe_pipeline::batch::MAX_REQUESTS + 1)
    );

    let mut no_basis = plan_of(10);
    no_basis.cost_basis = None;
    assert!(matches!(no_basis.refusal(), Some(BackfillError::NoCostBasis(10))));
    // With no question, no basis is needed.
    let mut nothing = plan_of(0);
    nothing.cost_basis = None;
    assert!(nothing.refusal().is_none());

    // 3000 × 0.004 × 0.5 = 6 US$: past the cap.
    assert!(matches!(
        plan_of(3000).refusal(),
        Some(BackfillError::Budget { .. })
    ));

    let mut waiting = plan_of(10);
    waiting.parts[0].waiting = 3;
    assert!(matches!(waiting.refusal(), Some(BackfillError::Pending(3))));
}
