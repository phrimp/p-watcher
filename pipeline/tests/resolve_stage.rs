//! Seam 1 (docs/specs/pipeline.md, Testing Decisions), slice 2.8: the place resolver stage,
//! with Places replayed at the HTTP boundary from the corpus's real recordings
//! (common::fake_places) and the LLM's picks from a local stand-in (common::FakeClaude).
//! Items are real soak rows, given an understanding with the mentions under test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{Canned, FakeClaude, FakeClock, TestDb, config_with_places, fake_places, message, soak_now};
use observe_pipeline::Pipeline;
use observe_pipeline::clock::Clock;
use observe_pipeline::intake::intake;
use observe_pipeline::places::place_core;
use observe_pipeline::review;

const DUC_NHUAN: &str = "tai-phuong-duc-nhuan-100261109115503285.htm";
const CAN_THO: &str = "cao-toc-tu-tp-hcm-di-can-tho-dieu-chinh-giao-thong-trong-20-ngay-5142724.html";

/// The configured pipeline with assembling let through: these items have no normalized
/// text (they start at `understood`), and the tests are about how they get past resolve.
fn through_resolve(config: &std::path::Path) -> Pipeline {
    Pipeline::with_config(config)
        .unwrap()
        .replace(std::sync::Arc::new(observe_pipeline::stages::PassThrough::new(
            "assemble",
            observe_pipeline::State::Resolved,
            observe_pipeline::State::Assembled,
        )))
        .unwrap()
        .replace(std::sync::Arc::new(observe_pipeline::stages::PassThrough::new(
            "publish",
            observe_pipeline::State::Assembled,
            observe_pipeline::State::Published,
        )))
        .unwrap()
}

/// A mention under test: place, role, district.
type MentionSpec<'a> = (&'a str, &'a str, &'a str);

/// Real inbox rows (by URL ending), taken in and given an understanding naming `mentions`
/// (place, role, district), as if the understand stage had decided it. Their ids, in order.
async fn understood(db: &TestDb, clock: &FakeClock, items: &[(&str, &[MentionSpec<'_>])]) -> Vec<i64> {
    for fixture in ["soak-20261109", "duplicates-20261111"] {
        let path = common::corpus_dir()
            .join("inbox")
            .join(format!("{fixture}.jsonl"));
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            if items
                .iter()
                .any(|(url, _)| row["url"].as_str().unwrap().ends_with(url))
            {
                db.insert_raw_item(&row).await;
            }
        }
    }
    intake(&db.pipeline, clock).await.unwrap();
    let mut ids = Vec::new();
    for (url, mentions) in items {
        let id: i64 = sqlx::query_scalar("SELECT id FROM ingest.raw_items WHERE url LIKE '%' || $1")
            .bind(url)
            .fetch_one(&db.admin)
            .await
            .unwrap();
        let mentions: Vec<serde_json::Value> = mentions
            .iter()
            .map(|(place, role, district)| serde_json::json!({"place": place, "role": role, "district": district}))
            .collect();
        sqlx::query("UPDATE pipeline.item_states SET state = 'understood' WHERE raw_item_id = $1")
            .bind(id)
            .execute(&db.admin)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
                 decided_by, confidence, signature, stage_version, understood_at)
             VALUES ($1, 'traffic', 'Tóm tắt của tin.', $2, 'ongoing', false, 'human:test', 1, 'sig', 'test', $3)",
        )
        .bind(id)
        .bind(serde_json::Value::Array(mentions))
        .bind(soak_now())
        .execute(&db.admin)
        .await
        .unwrap();
        ids.push(id);
    }
    ids
}

/// (outcome, place name, decided_by) of an item's mentions, in order.
async fn mentions(db: &TestDb, id: i64) -> Vec<(String, Option<String>, String)> {
    sqlx::query_as(
        "SELECT m.outcome, p.name, m.decided_by FROM pipeline.mentions m
           LEFT JOIN pipeline.places p ON p.id = m.place_id
          WHERE m.raw_item_id = $1 ORDER BY m.ordinal",
    )
    .bind(id)
    .fetch_all(&db.admin)
    .await
    .unwrap()
}

async fn state(db: &TestDb, id: i64) -> String {
    sqlx::query_scalar("SELECT state FROM pipeline.item_states WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

fn pick(answer: &str, candidate: u32, confidence: f64) -> Canned {
    let text =
        serde_json::json!({"answer": answer, "candidate": candidate, "confidence": confidence}).to_string();
    Canned::ok(message("claude-opus-5-5", &text, "end_turn"))
}

#[tokio::test]
async fn places_that_their_candidates_agree_on_resolve_without_asking() {
    let db = TestDb::new().await;
    let places = fake_places().await;
    let config = config_with_places("auto", &places.url, None);
    let clock = FakeClock::at(soak_now());
    let ids = understood(
        &db,
        &clock,
        &[(
            DUC_NHUAN,
            &[
                ("Bến xe An Sương", "site", ""),
                ("ngã tư Hàng Xanh", "site", ""),
                ("chợ Bà Chiểu", "site", ""),
                ("xã Bình Khánh", "area", ""),
                ("cầu Thủ Thiêm", "site", ""),
                ("cầu Ba Son", "reference", ""),
            ],
        )],
    )
    .await;
    through_resolve(&config)
        .run_until_idle(&db.pipeline, &clock)
        .await
        .unwrap();

    let got = mentions(&db, ids[0]).await;
    let names: Vec<Option<&str>> = got.iter().map(|(_, name, _)| name.as_deref()).collect();
    assert_eq!(
        names,
        [
            Some("Bến Xe An Sương"),
            Some("Vòng Xoay Hàng Xanh - 442 Điện Biên Phủ"),
            Some("Chợ Bà Chiểu"),
            Some("Bình Khánh"),
            Some("Cầu Thủ Thiêm"),
            None,
        ]
    );
    assert!(
        got[..5]
            .iter()
            .all(|(outcome, _, by)| outcome == "place" && by == "places:auto")
    );
    assert_eq!(
        (got[5].0.as_str(), got[5].2.as_str()),
        ("unresolved", "reference")
    );
    // The ward is an area (a circle), the others points.
    let kinds: Vec<(String, Option<i32>)> =
        sqlx::query_as("SELECT kind, radius_m FROM pipeline.places ORDER BY kind, id")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(kinds[0], ("area".to_string(), Some(1500)));
    assert!(kinds[1..].iter().all(|(k, r)| k == "point" && r.is_none()));
    assert_eq!(state(&db, ids[0]).await, "published");

    // The requests: the recorded body, the field mask and the key; the reference not looked up.
    let sent = places.sent();
    assert_eq!(sent.len(), 5);
    let (headers, body) = &sent[0];
    assert_eq!(
        body,
        &common::places_recording("ben-xe-an-suong.json")["request"]["body"]
    );
    let header = |name: &str| headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    assert_eq!(
        header("x-goog-api-key").as_deref(),
        Some("test-places-key-not-real")
    );
    assert_eq!(
        header("x-goog-fieldmask").as_deref(),
        Some("places.id,places.displayName,places.formattedAddress,places.location,places.types")
    );
}

#[tokio::test]
async fn a_place_the_candidates_dont_settle_is_picked_and_the_pick_answers_the_next_mention() {
    let db = TestDb::new().await;
    let places = fake_places().await;
    // The fifth candidate is the real bridge ("Cầu đi bộ vượt sông Sài Gòn - Thủ Thiêm").
    let claude = FakeClaude::start(vec![pick("candidate", 5, 0.9)]).await;
    let config = config_with_places("pick", &places.url, Some(&claude.url));
    let clock = FakeClock::at(soak_now() + chrono::Duration::days(2));
    let bridge: &[MentionSpec] = &[("cầu đi bộ Bạch Đằng - Thủ Thiêm", "site", "")];
    let ids = understood(&db, &clock, &[(DUC_NHUAN, bridge), (CAN_THO, bridge)]).await;
    through_resolve(&config)
        .run_until_idle(&db.pipeline, &clock)
        .await
        .unwrap();

    for id in &ids {
        let got = mentions(&db, *id).await;
        assert_eq!(got[0].0, "place");
        assert!(
            got[0]
                .1
                .as_deref()
                .unwrap()
                .starts_with("Cầu đi bộ vượt sông Sài Gòn"),
            "{got:?}"
        );
    }
    let first = mentions(&db, ids[0]).await;
    assert_eq!(first[0].2, "llm:claude-opus-5-5@pick_candidate/1");
    let second = mentions(&db, ids[1]).await;
    // The second reuses the first's pick (an alias example), with no call of its own;
    // a pick by the LLM alone doesn't become a rule (rules nobody saw don't act alone).
    assert_eq!(second[0].2, "llm:claude-opus-5-5@pick_candidate/1");
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.rules WHERE kind = 'alias'")
            .await,
        0
    );
    // One pick, one search: the second mention needed neither.
    assert_eq!((claude.sent().len(), places.sent().len()), (1, 1));
    let block = claude.sent()[0].1["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        block.contains("<candidates>") && block.contains("5. Cầu đi bộ vượt sông Sài Gòn"),
        "{block}"
    );
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.examples WHERE task = 'pick_candidate'")
            .await,
        1
    );
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.llm_calls WHERE task = 'pick_candidate' AND prompt_version = 'pick_candidate/1'")
            .await,
        1
    );
}

#[tokio::test]
async fn an_out_of_city_name_is_not_in_the_city_and_remembered_as_such() {
    let db = TestDb::new().await;
    let places = fake_places().await;
    // Thọ Quang is in Đà Nẵng: the restricted search only finds an unrelated boat in the city.
    let claude = FakeClaude::start(vec![pick("not_in_city", 0, 0.95)]).await;
    let config = config_with_places("negative", &places.url, Some(&claude.url));
    let clock = FakeClock::at(soak_now() + chrono::Duration::days(2));
    let tho_quang: &[MentionSpec] = &[("âu thuyền Thọ Quang", "site", "")];
    let ids = understood(&db, &clock, &[(DUC_NHUAN, tho_quang), (CAN_THO, tho_quang)]).await;
    through_resolve(&config)
        .run_until_idle(&db.pipeline, &clock)
        .await
        .unwrap();

    assert_eq!(mentions(&db, ids[0]).await[0].0, "not_in_city");
    let second = mentions(&db, ids[1]).await;
    assert_eq!(second[0].0, "not_in_city");
    assert_eq!(second[0].2, "llm:claude-opus-5-5@pick_candidate/1");
    let output: serde_json::Value =
        sqlx::query_scalar("SELECT output FROM pipeline.examples WHERE task = 'pick_candidate'")
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(output["not_in_city"], true);
    assert_eq!(claude.sent().len(), 1);
}

#[tokio::test]
async fn without_the_llm_a_person_picks_and_the_item_goes_on() {
    let db = TestDb::new().await;
    let places = fake_places().await;
    let config = config_with_places("person", &places.url, None);
    let clock = FakeClock::at(soak_now());
    let ids = understood(&db, &clock, &[(DUC_NHUAN, &[("nút giao An Phú", "site", "")])]).await;
    let pipeline = through_resolve(&config);
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(state(&db, ids[0]).await, "in_review");
    let open = review::open(&db.pipeline, "pick_candidate", 10).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].reason, "no_rule");
    assert_eq!(open[0].input["candidates"][0]["name"], "Nút giao thông An Phú");

    // A candidate number outside the list is refused.
    let bad = serde_json::json!({"answer": "candidate", "candidate": 9});
    assert!(
        review::answer(
            &db.pipeline,
            open[0].id,
            &bad,
            "human:tester",
            clock.now() + chrono::Duration::minutes(1)
        )
        .await
        .is_err()
    );
    let good = serde_json::json!({"answer": "candidate", "candidate": 1});
    review::answer(
        &db.pipeline,
        open[0].id,
        &good,
        "human:tester",
        clock.now() + chrono::Duration::minutes(1),
    )
    .await
    .unwrap();
    // The answer is applied to the candidates the question showed: it needs no Places,
    // even with Places off by then.
    let yaml = std::fs::read_to_string(config.join("places.yaml"))
        .unwrap()
        .replace("OBSERVE_TEST_PLACES_KEY", "OBSERVE_TEST_NO_SUCH_KEY");
    std::fs::write(config.join("places.yaml"), yaml).unwrap();
    let searched = places.sent().len();
    through_resolve(&config)
        .run_until_idle(&db.pipeline, &clock)
        .await
        .unwrap();
    assert_eq!(places.sent().len(), searched);

    let got = mentions(&db, ids[0]).await;
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_deref(), got[0].2.as_str()),
        ("place", Some("Nút giao thông An Phú"), "human:tester")
    );
    assert_eq!(state(&db, ids[0]).await, "published");
    assert_eq!(
        db.count("SELECT count(*) FROM pipeline.rules WHERE kind = 'alias' AND state = 'active'")
            .await,
        1
    );
}

#[tokio::test]
async fn without_places_credentials_mentions_stay_unresolved_and_items_go_on() {
    let db = TestDb::new().await;
    let places = fake_places().await;
    let config = config_with_places("off", &places.url, None);
    let yaml = std::fs::read_to_string(config.join("places.yaml"))
        .unwrap()
        .replace("OBSERVE_TEST_PLACES_KEY", "OBSERVE_TEST_NO_SUCH_KEY");
    std::fs::write(config.join("places.yaml"), yaml).unwrap();
    let clock = FakeClock::at(soak_now());
    let ids = understood(&db, &clock, &[(DUC_NHUAN, &[("Bến xe An Sương", "site", "")])]).await;
    through_resolve(&config)
        .run_until_idle(&db.pipeline, &clock)
        .await
        .unwrap();

    assert_eq!(
        mentions(&db, ids[0]).await,
        [("unresolved".to_string(), None, "places_off".to_string())]
    );
    assert_eq!(state(&db, ids[0]).await, "published");
    assert!(places.sent().is_empty());
}

#[tokio::test]
async fn a_query_is_asked_once_and_an_empty_answer_again_a_day_later() {
    let db = TestDb::new().await;
    let places = fake_places().await;
    let config = config_with_places("cache", &places.url, None);
    let clock = FakeClock::at(soak_now());
    // "phố Không Có" has no recording: Places finds nothing, so it stays unresolved (an
    // unknown name is not a pin, nor proof that the place is elsewhere).
    let both: &[MentionSpec] = &[("chợ Bà Chiểu", "site", ""), ("phố Không Có", "site", "")];
    let ids = understood(&db, &clock, &[(DUC_NHUAN, both), (CAN_THO, both)]).await;
    let pipeline = through_resolve(&config);
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(places.sent().len(), 2);
    assert_eq!(
        mentions(&db, ids[1]).await[1],
        ("unresolved".to_string(), None, "places:none".to_string())
    );

    clock.advance(chrono::Duration::hours(25));
    let all = observe_pipeline::replay::ReplayRange {
        stage: "resolve",
        source_id: None,
        since: soak_now() - chrono::Duration::days(30),
        until: None,
        reason: "cache",
        selection: None,
    };
    observe_pipeline::replay::replay(&pipeline, &db.pipeline, &all, &clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    // Only the empty answer was asked again (once, then cached for the other item).
    assert_eq!(places.sent().len(), 3);
}

#[test]
fn the_words_a_candidate_must_name() {
    assert_eq!(
        place_core("208 đường Nguyễn Hữu Cảnh, Bình Thạnh"),
        "nguyen huu canh"
    );
    assert_eq!(place_core("ngã tư Hàng Xanh"), "hang xanh");
    assert_eq!(place_core("45/3 Hẻm 12a Lê Lợi"), "le loi");
    assert_eq!(place_core("Q1"), "");
    assert_eq!(place_core("cầu Sài Gòn"), "cau sai gon");
}

/// What the matching rules make of every recorded Places answer: one place, or a pick.
#[test]
fn each_recorded_answer_names_one_place_or_needs_a_pick() {
    use observe_pipeline::places::{Matched, candidates, match_candidates};
    let cases = [
        // One place: the candidates that name it agree.
        ("ben-xe-an-suong.json", false, Some("Bến Xe An Sương")),
        (
            "nga-tu-hang-xanh.json",
            false,
            Some("Vòng Xoay Hàng Xanh - 442 Điện Biên Phủ"),
        ),
        ("cho-ba-chieu.json", false, Some("Chợ Bà Chiểu")),
        ("cau-sai-gon.json", false, Some("Cầu Sài Gòn")),
        ("cau-thu-thiem.json", false, Some("Cầu Thủ Thiêm")),
        ("cu-chi.json", true, Some("Củ Chi")),
        ("xa-binh-khanh.json", true, Some("Bình Khánh")),
        ("208-nguyen-huu-canh.json", false, Some("Sens House Saigon")),
        // A pick: Bạch Đằng in Thủ Dầu Một vs the Q1 wharf park, 20 km apart.
        ("bach-dang.json", false, None),
        // A pick: no candidate names it (the square, the bridge, An Phú, Thọ Quang).
        ("quang-truong-trung-tam-thu-thiem.json", false, None),
        ("cau-di-bo-bach-dang-thu-thiem.json", false, None),
        ("nut-giao-an-phu.json", false, None),
        ("au-thuyen-tho-quang.json", false, None),
        // A pick: a street's points spread over kilometres.
        ("duong-vo-chi-cong.json", false, None),
        ("duong-kha-van-can-phuong-hiep-binh.json", false, None),
        ("duong-nguyen-huu-canh-binh-thanh.json", false, None),
        ("quoc-lo-13.json", false, None),
    ];
    for (file, area, expected) in cases {
        let recording = common::places_recording(file);
        let found = candidates(&recording["response"]);
        let got = match match_candidates(recording["query"].as_str().unwrap(), area, &found, 500.0) {
            Matched::One(c) => Some(c.name),
            Matched::Unsure => None,
        };
        assert_eq!(got.as_deref(), expected, "{file}");
    }
}
