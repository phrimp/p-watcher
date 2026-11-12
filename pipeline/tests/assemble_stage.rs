//! Seam 1 (docs/specs/pipeline.md, Testing Decisions), slice 2.9: the story assembler stage
//! on real corpus items (normalized by the real normalizer), given the understanding and
//! resolved places under test, with the LLM's same-story answers from a local stand-in
//! (common::FakeClaude).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use common::{Canned, FakeClaude, FakeClock, TestDb, config_with_llm, message, scratch_config};
use observe_pipeline::stages::PassThrough;
use observe_pipeline::{Pipeline, State, review};

/// A place an item names: (place id, role, outcome).
type Placed<'a> = (Option<&'a str>, &'a str, &'a str);

/// A real inbox row (by its fixture, under corpus/ or the local corpus, and the end of its
/// URL) with the understanding and the resolved mentions the test gives it.
struct Given<'a> {
    fixture: &'a str,
    local: bool,
    url: &'a str,
    category: &'a str,
    status: &'a str,
    mentions: &'a [Placed<'a>],
}

impl<'a> Given<'a> {
    fn public(fixture: &'a str, url: &'a str, category: &'a str, mentions: &'a [Placed<'a>]) -> Given<'a> {
        Given {
            fixture,
            local: false,
            url,
            category,
            status: "ongoing",
            mentions,
        }
    }
}

const GOLDEN: &str = "golden-items";
const SOAK: &str = "soak-20261109";
const ALERTS: &str = "alerts-20261110";

/// The An Phú interchange and a point on Lương Định Của 200 m from it.
const AN_PHU: &[Placed] = &[(Some("places:an-phu"), "site", "place")];
const LUONG_DINH_CUA: &[Placed] = &[(Some("places:luong-dinh-cua"), "site", "place")];
const HIEP_BINH: &[Placed] = &[(Some("places:kha-van-can"), "site", "place")];
const NO_PLACE: &[Placed] = &[];
const ECCO: &[Placed] = &[(None, "reference", "unresolved")];

/// The fb.cauduongvietnam posts about the An Phú interchange (2026-11-03), oldest first.
const AN_PHU_POSTS: [&str; 8] = [
    "1608492911290148",
    "1608568254615947",
    "1608652571274182",
    "1608766797929426",
    "1608824941256945",
    "1608921427913963",
    "1608975244575248",
    "1609019194570853",
];

fn row(given: &Given) -> serde_json::Value {
    let dir = if given.local {
        common::corpus_local_dir().unwrap()
    } else {
        common::corpus_dir()
    };
    let path = dir.join("inbox").join(format!("{}.jsonl", given.fixture));
    let text = std::fs::read_to_string(&path).unwrap();
    let mut row: serde_json::Value = text
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|row| row["url"].as_str().unwrap().ends_with(given.url) || row["external_id"] == given.url)
        .unwrap_or_else(|| panic!("{} not in {}", given.url, path.display()));
    // Golden rows carry no storage fields: as ingestion would have stored them.
    if row.get("content_hash").is_none() {
        row["content_hash"] = serde_json::json!(format!("test-{}", given.url));
        row["version"] = serde_json::json!(1);
        row["first_seen_at"] = row["fetched_at"].clone();
    }
    row
}

/// The places the tests' mentions resolve to.
async fn places(db: &TestDb) {
    for (id, lon, lat, name) in [
        ("places:an-phu", 106.7468, 10.7932, "Nút giao An Phú"),
        ("places:luong-dinh-cua", 106.7468, 10.7914, "Đường Lương Định Của"),
        ("places:kha-van-can", 106.7270, 10.8470, "Đường Kha Vạn Cân"),
    ] {
        sqlx::query(
            "INSERT INTO pipeline.places (id, kind, geom, name, created_at, updated_at)
             VALUES ($1, 'point', ST_SetSRID(ST_MakePoint($2, $3), 4326)::geography, $4, now(), now())",
        )
        .bind(id)
        .bind(lon)
        .bind(lat)
        .bind(name)
        .execute(&db.admin)
        .await
        .unwrap();
    }
}

/// Takes the items in (in the order given), gives them their understanding and mentions,
/// and runs the pipeline with the stages before assembling let through (the normalizer
/// real). Their ids, in order.
async fn assemble(db: &TestDb, clock: &FakeClock, pipeline: &Pipeline, items: &[Given<'_>]) -> Vec<i64> {
    places(db).await;
    let mut ids = Vec::new();
    for given in items {
        let id = db.insert_raw_item(&row(given)).await;
        ids.push(id);
    }
    observe_pipeline::intake::intake(&db.pipeline, clock)
        .await
        .unwrap();
    for (id, given) in ids.iter().zip(items) {
        let mentions: Vec<serde_json::Value> = given
            .mentions
            .iter()
            .enumerate()
            .map(|(i, (_, role, _))| serde_json::json!({"place": format!("nơi {i}"), "role": role, "district": ""}))
            .collect();
        sqlx::query(
            "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
                 decided_by, confidence, signature, stage_version, understood_at)
             VALUES ($1, $2, $3, $4, $5, false, 'human:test', 1, 'sig', 'test', $6)",
        )
        .bind(id)
        .bind(given.category)
        .bind(format!("Tóm tắt tin {}", given.url))
        .bind(serde_json::Value::Array(mentions))
        .bind(given.status)
        .bind(clock.now_minus(Duration::zero()))
        .execute(&db.admin)
        .await
        .unwrap();
        for (ordinal, (place_id, role, outcome)) in given.mentions.iter().enumerate() {
            sqlx::query(
                "INSERT INTO pipeline.mentions (raw_item_id, ordinal, place_text, role, outcome, place_id, decided_by,
                     stage_version, resolved_at)
                 VALUES ($1, $2, 'nơi', $3, $4, $5, 'test', 'test', now())",
            )
            .bind(id)
            .bind(i32::try_from(ordinal).unwrap())
            .bind(role)
            .bind(outcome)
            .bind(place_id)
            .execute(&db.admin)
            .await
            .unwrap();
        }
    }
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    ids
}

/// The configured pipeline with the stages between normalizing and assembling let through.
fn pipeline(config: &std::path::Path) -> Pipeline {
    let mut pipeline = Pipeline::with_config(config).unwrap();
    for (name, from, to) in [
        ("gate", State::Normalized, State::Accepted),
        ("dedupe", State::Accepted, State::Canonical),
        ("understand", State::Canonical, State::Understood),
        ("resolve", State::Understood, State::Resolved),
    ] {
        pipeline = pipeline
            .replace(Arc::new(PassThrough::new(name, from, to)))
            .unwrap();
    }
    pipeline
}

/// A stand-in Claude answering every same-story question with `answer`.
async fn claude_says(answer: &'static str) -> FakeClaude {
    FakeClaude::serve(Arc::new(move |_| {
        let text = serde_json::json!({"answer": answer, "confidence": 0.9}).to_string();
        Canned::ok(message("claude-opus-5-5", &text, "end_turn"))
    }))
    .await
}

fn config_with_same_story(name: &str, claude_url: &str) -> std::path::PathBuf {
    let dir = config_with_llm(name, claude_url, 5.0, 0);
    let mut llm = std::fs::read_to_string(dir.join("llm.yaml")).unwrap();
    llm.push_str(
        "  same_story: {model: claude-opus-5-5, effort: low, max_tokens: 1000, prompt: '1', confidence_threshold: 0.7}\n",
    );
    std::fs::write(dir.join("llm.yaml"), llm).unwrap();
    dir
}

/// Each item's story (None: in none), in the order of `ids`.
async fn stories_of(db: &TestDb, ids: &[i64]) -> Vec<Option<i64>> {
    let mut out = Vec::new();
    for id in ids {
        let story: Option<i64> =
            sqlx::query_scalar("SELECT story_id FROM pipeline.story_items WHERE raw_item_id = $1")
                .bind(id)
                .fetch_one(&db.admin)
                .await
                .unwrap();
        out.push(story);
    }
    out
}

#[derive(Debug, sqlx::FromRow)]
struct Story {
    state: String,
    items: i32,
    sources: i32,
    official: bool,
    placed: bool,
    last_seen: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

async fn story(db: &TestDb, id: i64) -> Story {
    sqlx::query_as(
        "SELECT state, items, sources, official, placed, last_seen, expires_at FROM pipeline.stories WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&db.admin)
    .await
    .unwrap()
}

async fn joined_by(db: &TestDb, id: i64) -> String {
    sqlx::query_scalar("SELECT joined_by FROM pipeline.story_items WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

async fn item_state(db: &TestDb, id: i64) -> String {
    sqlx::query_scalar("SELECT state FROM pipeline.item_states WHERE raw_item_id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

fn soak_clock() -> FakeClock {
    FakeClock::at(common::soak_now())
}

#[tokio::test]
async fn the_an_phu_posts_group_into_one_story_and_other_works_stay_apart() {
    let db = TestDb::new().await;
    let claude = claude_says("same").await;
    let config = config_with_same_story("an-phu", &claude.url);
    let clock = soak_clock();
    let mut items = vec![Given::public(
        GOLDEN,
        "1608325801306859",
        "infrastructure",
        HIEP_BINH,
    )];
    for (i, post) in AN_PHU_POSTS.iter().enumerate() {
        // One post names only Lương Định Của, 200 m from the interchange.
        let places = if i == 2 { LUONG_DINH_CUA } else { AN_PHU };
        items.push(Given::public(GOLDEN, post, "infrastructure", places));
    }
    // The same page on the interchange six days later: past the day's window.
    items.push(Given::public(SOAK, "1615907027215403", "infrastructure", AN_PHU));
    let ids = assemble(&db, &clock, &pipeline(&config), &items).await;

    let stories = stories_of(&db, &ids).await;
    let an_phu = stories[1];
    assert!(stories[1..9].iter().all(|s| *s == an_phu), "{stories:?}");
    assert_ne!(stories[0], an_phu, "Kha Vạn Cân is another works");
    assert_ne!(stories[9], an_phu, "six days later is a new story");
    for id in &ids {
        assert_eq!(item_state(&db, *id).await, "published");
    }

    let s = story(&db, an_phu.unwrap()).await;
    assert_eq!((s.items, s.sources, s.official, s.placed), (8, 1, false, true));
    // One page, an outlet: emerging. Live for its category's 3 days after the last post.
    assert_eq!(s.state, "emerging");
    assert_eq!(s.expires_at - s.last_seen, Duration::days(3));
    let now_state = |at: DateTime<Utc>| {
        let pool = db.admin.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT pipeline.story_state(state, expires_at, $2) FROM pipeline.stories WHERE id = $1",
            )
            .bind(an_phu)
            .bind(at)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(now_state(s.last_seen + Duration::days(1)).await, "emerging");
    assert_eq!(now_state(s.last_seen + Duration::days(4)).await, "expired");

    // Only pairs whose text was unsure were asked about, and each named the story.
    for (_, body) in claude.sent() {
        let user = body["messages"].to_string();
        assert!(user.contains("<story>"), "{user}");
    }
    let asked: i64 = db
        .count("SELECT count(*) FROM pipeline.story_items WHERE joined_by LIKE 'llm:%'")
        .await;
    assert_eq!(usize::try_from(asked).unwrap(), claude.sent().len());
}

#[tokio::test]
async fn the_ecco_closure_from_an_outlet_and_a_community_page_is_one_confirmed_story() {
    if common::corpus_local_dir().is_none() {
        eprintln!("no corpus-local mounted: the ECCO posts (a community page) are private; skipped");
        return;
    }
    let db = TestDb::new().await;
    let claude = claude_says("same").await;
    let config = config_with_same_story("ecco", &claude.url);
    let clock = soak_clock();
    let local = |url| Given {
        fixture: GOLDEN,
        local: true,
        url,
        category: "community",
        status: "info",
        mentions: ECCO,
    };
    let items = [
        Given {
            status: "info",
            ..Given::public(GOLDEN, "5140178.html", "community", ECCO)
        },
        local("1183881853969566"),
        local("1183944687296616"),
        local("1184615000562918"),
    ];
    let ids = assemble(&db, &clock, &pipeline(&config), &items).await;

    let stories = stories_of(&db, &ids).await;
    assert!(stories.iter().all(|s| *s == stories[0]), "{stories:?}");
    let s = story(&db, stories[0].unwrap()).await;
    // VnExpress and the page: two independent sources, then more reports.
    assert_eq!((s.items, s.sources, s.placed), (4, 2, false));
    assert_eq!(s.state, "updating");
}

#[tokio::test]
async fn an_official_source_confirms_a_story_alone() {
    let db = TestDb::new().await;
    let claude = claude_says("same").await;
    let config = config_with_same_story("official", &claude.url);
    let clock = soak_clock();
    // The government page on the new electricity tariff.
    let ids = assemble(
        &db,
        &clock,
        &pipeline(&config),
        &[Given::public(GOLDEN, "1620954563402651", "notice", NO_PLACE)],
    )
    .await;
    let first = stories_of(&db, &ids).await[0].unwrap();
    let s = story(&db, first).await;
    assert_eq!((s.state.as_str(), s.sources, s.official), ("confirmed", 1, true));
}

#[tokio::test]
async fn two_outlets_with_the_same_news_confirm_it_without_asking() {
    let db = TestDb::new().await;
    // No llm.yaml: an unsure pair would go to a person.
    let config = scratch_config("outlets");
    let clock = soak_clock();
    let ids = assemble(
        &db,
        &clock,
        &pipeline(&config),
        &[
            Given::public(GOLDEN, "185261105162650056.htm", "notice", NO_PLACE),
            Given::public(GOLDEN, "100261105182331875.htm", "notice", NO_PLACE),
        ],
    )
    .await;
    let stories = stories_of(&db, &ids).await;
    assert_eq!(stories[0], stories[1]);
    let s = story(&db, stories[0].unwrap()).await;
    assert_eq!((s.state.as_str(), s.items, s.sources), ("confirmed", 2, 2));
    assert_eq!(joined_by(&db, ids[1]).await, "text");
    assert_eq!(db.count("SELECT count(*) FROM pipeline.review_queue").await, 0);
}

#[tokio::test]
async fn an_item_whose_places_are_all_elsewhere_is_in_no_story() {
    let db = TestDb::new().await;
    let config = scratch_config("elsewhere");
    let clock = soak_clock();
    // The government page's flood alert for Thanh Hóa.
    let ids = assemble(
        &db,
        &clock,
        &pipeline(&config),
        &[Given::public(
            ALERTS,
            "1626979609466813",
            "weather",
            &[(None, "area", "not_in_city")],
        )],
    )
    .await;
    assert_eq!(stories_of(&db, &ids).await, [None]);
    assert_eq!(joined_by(&db, ids[0]).await, "not_in_city");
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 0);
    assert_eq!(item_state(&db, ids[0]).await, "published");
}

/// Two An Phú posts whose texts are only partly alike.
fn unsure_pair() -> [Given<'static>; 2] {
    [
        Given::public(GOLDEN, "1608492911290148", "infrastructure", AN_PHU),
        Given::public(GOLDEN, "1608766797929426", "infrastructure", AN_PHU),
    ]
}

#[tokio::test]
async fn a_persons_judgement_is_remembered_for_the_pair() {
    let db = TestDb::new().await;
    let config = scratch_config("judgement");
    let clock = soak_clock();
    let pipeline = pipeline(&config);
    let ids = assemble(&db, &clock, &pipeline, &unsure_pair()).await;

    // No LLM: the second post waits for a person.
    assert_eq!(item_state(&db, ids[1]).await, "in_review");
    let questions = review::open(&db.pipeline, "same_story", 10).await.unwrap();
    assert_eq!(questions.len(), 1);
    let q = &questions[0];
    assert_eq!(q.raw_item_id, ids[1]);
    let story_id = q.input["story_id"].as_i64().unwrap();
    assert_eq!(stories_of(&db, &ids[..1]).await, [Some(story_id)]);
    review::answer(
        &db.pipeline,
        q.id,
        &serde_json::json!({"answer": "same"}),
        "human:tester",
        clock.now_minus(Duration::zero()),
    )
    .await
    .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(stories_of(&db, &ids).await, [Some(story_id), Some(story_id)]);
    assert_eq!(joined_by(&db, ids[1]).await, "human:tester");

    // A replay of both: the pair is answered by the remembered judgement, nobody is asked.
    clock.advance(Duration::minutes(5));
    let all = observe_pipeline::replay::ReplayRange {
        stage: "assemble",
        source_id: None,
        since: common::soak_now() - Duration::days(30),
        until: None,
        reason: "test",
    };
    observe_pipeline::replay::replay(&pipeline, &db.pipeline, &all, &clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let again = stories_of(&db, &ids).await;
    assert_eq!(again[0], again[1]);
    assert!(joined_by(&db, ids[1]).await.starts_with("judgement:"));
    assert!(
        review::open(&db.pipeline, "same_story", 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(story(&db, again[0].unwrap()).await.items, 2);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 1);
}

#[tokio::test]
async fn the_llms_judgement_is_reused_for_the_pair_without_a_call() {
    let db = TestDb::new().await;
    let claude = claude_says("different").await;
    let config = config_with_same_story("llm-judgement", &claude.url);
    let clock = soak_clock();
    let pipeline = pipeline(&config);
    let ids = assemble(&db, &clock, &pipeline, &unsure_pair()).await;

    assert_eq!(claude.sent().len(), 1);
    let stories = stories_of(&db, &ids).await;
    assert_ne!(stories[0], stories[1], "the LLM said different");
    assert!(
        joined_by(&db, ids[1])
            .await
            .starts_with("founded|llm:claude-opus-5-5@same_story/1")
    );
    let calls: i64 = db
        .count("SELECT count(*) FROM pipeline.llm_calls WHERE task = 'same_story' AND outcome = 'ok'")
        .await;
    assert_eq!(calls, 1);

    let all = observe_pipeline::replay::ReplayRange {
        stage: "assemble",
        source_id: None,
        since: common::soak_now() - Duration::days(30),
        until: None,
        reason: "test",
    };
    observe_pipeline::replay::replay(&pipeline, &db.pipeline, &all, &clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    assert_eq!(claude.sent().len(), 1, "no second call for the same pair");
    let again = stories_of(&db, &ids).await;
    assert_ne!(again[0], again[1]);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 2);
}
