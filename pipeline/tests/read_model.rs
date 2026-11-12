//! Slice 2.11, the read model publisher (pipeline spec, "Read model publisher"; system
//! spec, "Read model views"): real corpus items through assembling and publishing, then
//! the views' rows at a chosen time (`pipeline.*_at`, which the `read.*_v1` views call
//! with now()). Expected values are hand-checked against the items.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::{DateTime, Duration, TimeZone, Utc};
use common::given::*;
use common::{TestDb, scratch_config};
use regex::Regex;

fn at(day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, day, hour, 0, 0).unwrap()
}

const PHU_MY_TN: &str = "185261105162650056.htm";
const PHU_MY_TT: &str = "100261105182331875.htm";
const PHU_MY_TITLE: &str = "TP.HCM sáp nhập Trung tâm y tế khu vực Phú Mỹ vào Bệnh viện Nhân dân Gia Định";

#[derive(Debug, sqlx::FromRow)]
struct LiveStory {
    story_id: i64,
    category: String,
    state: String,
    summary: String,
    sources: i32,
    places: serde_json::Value,
    links: serde_json::Value,
    city_wide: bool,
}

async fn live_stories(db: &TestDb, when: DateTime<Utc>) -> Vec<LiveStory> {
    sqlx::query_as(
        "SELECT story_id, category, state, summary, sources, places, links, city_wide
           FROM pipeline.live_stories_at($1) ORDER BY first_seen",
    )
    .bind(when)
    .fetch_all(&db.admin)
    .await
    .unwrap()
}

/// Three An Phú posts (one story, at the interchange), the Kha Vạn Cân works (another
/// place), and Thanh Niên's and Tuổi Trẻ's Phú Mỹ merger news (no place: city-wide).
async fn scene(db: &TestDb) -> Vec<i64> {
    let config = scratch_config("read-model");
    let clock = soak_clock();
    let items = [
        Given::public(GOLDEN, "1608325801306859", "infrastructure", HIEP_BINH),
        Given::public(GOLDEN, AN_PHU_POSTS[6], "infrastructure", AN_PHU),
        Given::public(GOLDEN, AN_PHU_POSTS[7], "infrastructure", AN_PHU),
        Given {
            status: "info",
            summary: Some(
                "Sáp nhập Trung tâm Y tế khu vực Phú Mỹ, liên hệ 0903 123 456, hopthu@benhvien.vn hoặc xe 51F-123.45",
            ),
            ..Given::public(GOLDEN, PHU_MY_TN, "notice", NO_PLACE)
        },
        Given {
            status: "info",
            ..Given::public(GOLDEN, PHU_MY_TT, "notice", NO_PLACE)
        },
    ];
    assemble(db, &clock, &pipeline(&config), &items).await
}

#[tokio::test]
async fn live_stories_show_scrubbed_summaries_places_links_and_the_city_feed() {
    let db = TestDb::new().await;
    let ids = scene(&db).await;
    for id in &ids {
        assert_eq!(item_state(&db, *id).await, "published");
    }

    // 2026-11-05 13:00: all three stories live (works for 3 days after their last post; the
    // merger news since 09:46 that day).
    let live = live_stories(&db, at(5, 13)).await;
    assert_eq!(live.len(), 3);
    let (kha_van_can, an_phu, phu_my) = (&live[0], &live[1], &live[2]);

    assert_eq!(
        (an_phu.category.as_str(), an_phu.state.as_str()),
        ("infrastructure", "emerging")
    );
    assert_eq!(
        an_phu.places,
        serde_json::json!([{"place_id": "places:an-phu", "role": "site"}])
    );
    assert_eq!(an_phu.links.as_array().unwrap().len(), 2);
    // A Facebook page post has no title; the page is an outlet, so its name is shown.
    assert_eq!(an_phu.links[0]["title"], serde_json::Value::Null);
    assert_eq!(an_phu.links[0]["label"], "Cầu Đường Việt Nam");
    assert!(!an_phu.city_wide && !kha_van_can.city_wide);
    assert_eq!(kha_van_can.places[0]["place_id"], "places:kha-van-can");

    // The merger: two outlets, confirmed, city-wide; the phone, the email and the plate in
    // its summary are masked; the outlets' titles and names are shown, newest first.
    assert_eq!(
        (phu_my.state.as_str(), phu_my.sources, phu_my.city_wide),
        ("confirmed", 2, true)
    );
    assert_eq!(
        phu_my.summary,
        "Sáp nhập Trung tâm Y tế khu vực Phú Mỹ, liên hệ [số điện thoại], [email] hoặc xe [biển số]"
    );
    assert_eq!(phu_my.links[1]["title"], PHU_MY_TITLE);
    assert_eq!(phu_my.links[1]["label"], "Thanh Niên");
    assert_eq!(phu_my.links[0]["label"], "Tuổi Trẻ");
    let feed: Vec<i64> =
        sqlx::query_scalar("SELECT story_id FROM pipeline.live_stories_at($1) WHERE city_wide")
            .bind(at(5, 13))
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(feed, [phu_my.story_id]);

    // Places with live stories: the interchange and Kha Vạn Cân, one story each.
    let places: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT place_id, live_stories, newest_category FROM pipeline.live_places_at($1) ORDER BY place_id",
    )
    .bind(at(5, 13))
    .fetch_all(&db.admin)
    .await
    .unwrap();
    assert_eq!(
        places,
        [
            ("places:an-phu".to_string(), 1, "infrastructure".to_string()),
            ("places:kha-van-can".to_string(), 1, "infrastructure".to_string()),
        ]
    );

    // 2026-11-06 13:00: the An Phú story expired at 12:30 (3 days after its last post), and
    // so did Kha Vạn Cân's; the merger news lives on.
    let live = live_stories(&db, at(6, 13)).await;
    assert_eq!(
        live.iter().map(|s| s.story_id).collect::<Vec<_>>(),
        [phu_my.story_id]
    );
}

#[tokio::test]
async fn story_changes_record_new_updated_and_expired_stories() {
    let db = TestDb::new().await;
    scene(&db).await;
    let live = live_stories(&db, at(5, 13)).await;
    let an_phu = live[1].story_id;
    // Changes are stamped with the pipeline's clock (the soak's, 2026-11-10 09:00) and the
    // expiry with the story's own end: ask an hour after the publication.
    let changes = |db: &TestDb| {
        let pool = db.admin.clone();
        async move {
            sqlx::query_as::<_, (Option<i64>, String)>(
                "SELECT change_id, kind FROM pipeline.story_changes_at($1) WHERE story_id = $2 ORDER BY kind, change_id",
            )
            .bind(common::soak_now() + Duration::hours(1))
            .bind(an_phu)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    // Its first published post made it new, the second updated it; it expired at 12:30 on
    // the 6th. Recorded changes carry their id (the clients' cursor), the expiry none.
    let first = changes(&db).await;
    let kinds: Vec<&str> = first.iter().map(|(_, k)| k.as_str()).collect();
    assert_eq!(kinds, ["new", "removed", "updated"]);
    assert!(first[0].0.is_some() && first[1].0.is_none() && first[2].0.is_some());

    // A replay of the publish stage: the story is only updated, never new again.
    let config = scratch_config("republish");
    let pipeline = pipeline(&config);
    let all = observe_pipeline::replay::ReplayRange {
        stage: "publish",
        source_id: None,
        since: common::soak_now() - Duration::days(30),
        until: None,
        reason: "test",
    };
    let clock = soak_clock();
    observe_pipeline::replay::replay(&pipeline, &db.pipeline, &all, &clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let again = changes(&db).await;
    let kinds: Vec<&str> = again.iter().map(|(_, k)| k.as_str()).collect();
    assert_eq!(kinds, ["new", "removed", "updated", "updated", "updated"]);
}

#[tokio::test]
async fn a_community_source_shows_neither_its_title_nor_its_name() {
    let db = TestDb::new().await;
    // The Phú Mỹ news as if Thanh Niên were a community page.
    let config = scratch_config("community");
    let sources = std::fs::read_to_string(config.join("sources.yaml")).unwrap();
    let (before, after) = sources.split_once("  - id: rss.thanhnien.thoi-su").unwrap();
    let after = after.replacen("trust: outlet", "trust: community", 1);
    std::fs::write(
        config.join("sources.yaml"),
        format!("{before}  - id: rss.thanhnien.thoi-su{after}"),
    )
    .unwrap();
    let items = [Given {
        status: "info",
        ..Given::public(GOLDEN, PHU_MY_TN, "notice", NO_PLACE)
    }];
    assemble(&db, &soak_clock(), &pipeline(&config), &items).await;

    let live = live_stories(&db, at(5, 13)).await;
    let link = &live[0].links[0];
    assert_eq!(
        (&link["title"], &link["label"]),
        (&serde_json::Value::Null, &serde_json::Value::Null)
    );
    assert!(link["url"].as_str().unwrap().ends_with(PHU_MY_TN));
}

#[tokio::test]
async fn hot_areas_show_their_cell_and_whether_hot_or_cooling() {
    let db = TestDb::new().await;
    for (lat, lon, qualifying) in [(540, 5335, true), (538, 5334, false)] {
        sqlx::query(
            "INSERT INTO pipeline.hot_areas (cell_lat, cell_lon, cell_degrees, heat, sources, hot_since, last_hot_at,
                 hot_until, updated_at, qualifying)
             VALUES ($1, $2, 0.02, 2.5, 2, $3, $3, $4, $3, $5)",
        )
        .bind(lat)
        .bind(lon)
        .bind(at(9, 10))
        .bind(at(9, 10) + Duration::minutes(30))
        .bind(qualifying)
        .execute(&db.admin)
        .await
        .unwrap();
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT state, concat_ws(' ', round(ST_XMin(cell)::numeric, 4), round(ST_YMin(cell)::numeric, 4),
                               round(ST_XMax(cell)::numeric, 4), round(ST_YMax(cell)::numeric, 4))
           FROM pipeline.hot_areas_at($1) ORDER BY state DESC",
    )
    .bind(at(9, 10) + Duration::minutes(10))
    .fetch_all(&db.admin)
    .await
    .unwrap();
    assert_eq!(rows[0].0, "hot");
    assert_eq!(rows[1].0, "cooling");
    // Cell (540, 5335) of 0.02°: 10.80–10.82 N, 106.70–106.72 E.
    assert_eq!(rows[0].1, "106.7000 10.8000 106.7200 10.8200");
    // Past their end: gone.
    let later: i64 = sqlx::query_scalar("SELECT count(*) FROM pipeline.hot_areas_at($1)")
        .bind(at(9, 11))
        .fetch_one(&db.admin)
        .await
        .unwrap();
    assert_eq!(later, 0);
}

#[tokio::test]
async fn the_server_role_reads_the_views_and_nothing_else() {
    let db = TestDb::new().await;
    scene(&db).await;
    for view in [
        "read.live_stories_v1",
        "read.city_feed_v1",
        "read.live_places_v1",
        "read.hot_areas_v1",
        "read.story_changes_v1",
    ] {
        sqlx::query(&format!("SELECT * FROM {view}"))
            .fetch_all(&db.reader)
            .await
            .unwrap_or_else(|e| panic!("{view}: {e}"));
    }
    for table in [
        "pipeline.published_items",
        "pipeline.items_published_v0",
        "ingest.raw_items",
    ] {
        let denied = sqlx::query(&format!("SELECT * FROM {table}"))
            .fetch_all(&db.reader)
            .await
            .unwrap_err();
        assert!(
            denied.to_string().contains("permission denied"),
            "{table}: {denied}"
        );
    }
}

/// Phone numbers and licence plates, as the normalizer recognises them.
fn personal() -> Regex {
    Regex::new(
        r"(?:\+84[ .]?|\b0)[35789](?:[ .]?\d){8}\b|\b02\d(?:[ .]?\d){8}\b|\b\d{2}-?[A-Z][A-Z0-9]?[- ]?(?:\d{3}\.?[\dxX]{2}|\d{4,5})\b",
    )
    .unwrap()
}

#[tokio::test]
async fn phones_and_plates_from_real_ads_and_posts_never_reach_the_views() {
    let Some(local) = common::corpus_local_dir() else {
        eprintln!("no corpus-local mounted: the real ads and the plate post are private; skipped");
        return;
    };
    let db = TestDb::new().await;
    // Worst case: the whole text of each real ad (the 2026-11-03 search results, with shop
    // phone numbers) taken as the summary and its first line as the title, from an outlet
    // (whose titles are shown); and the community post with a plate.
    let cases: Vec<serde_json::Value> =
        serde_saphyr::from_str(&std::fs::read_to_string(local.join("quality/cases.yaml")).unwrap()).unwrap();
    let mut texts = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let text = case["text"].as_str().unwrap();
        if personal().is_match(text) {
            texts.push((format!("ad-{i}"), text.to_string()));
        }
    }
    assert!(texts.len() >= 3, "the real ads carry phone numbers");
    let golden = std::fs::read_to_string(local.join("inbox/golden-items.jsonl")).unwrap();
    let plate_post: serde_json::Value = golden
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|r| r["external_id"] == "1630762555762801")
        .unwrap();
    let clock = soak_clock();
    for (id, text) in &texts {
        let row = serde_json::json!({
            "schema_version": 1, "source_id": "rss.vnexpress.thoi-su", "item_kind": "post",
            "external_id": id, "url": format!("https://vnexpress.net/{id}.html"),
            "title": text.lines().next().unwrap(), "text": text,
            "published_at": "2026-11-03T09:00:00Z", "published_at_estimated": false,
            "engagement": {}, "media_urls": [], "fetched_at": "2026-11-03T10:00:00Z",
            "content_hash": id, "version": 1, "first_seen_at": "2026-11-03T10:00:00Z",
        });
        db.insert_raw_item(&row).await;
    }
    let mut plate_row = plate_post.clone();
    plate_row["content_hash"] = serde_json::json!("plate-post");
    plate_row["version"] = serde_json::json!(1);
    plate_row["first_seen_at"] = plate_row["fetched_at"].clone();
    db.insert_raw_item(&plate_row).await;
    observe_pipeline::intake::intake(&db.pipeline, &clock)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
             decided_by, confidence, signature, stage_version, understood_at)
         SELECT id, 'community', coalesce(text, title), '[]', 'info', false, 'human:test', 1, 'sig', 'test', now()
           FROM ingest.raw_items",
    )
    .execute(&db.admin)
    .await
    .unwrap();
    let pipeline = pipeline(&scratch_config("scrub"));
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    // Ads alike in parts make same-story questions (no LLM here): each is its own story.
    for _ in 0..texts.len() {
        let open = observe_pipeline::review::open(&db.pipeline, "same_story", 50)
            .await
            .unwrap();
        if open.is_empty() {
            break;
        }
        for q in open {
            observe_pipeline::review::answer(
                &db.pipeline,
                q.id,
                &serde_json::json!({"answer": "different"}),
                "human:test",
                clock.now_minus(Duration::zero()),
            )
            .await
            .unwrap();
        }
        pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    }

    let published: i64 = db.count("SELECT count(*) FROM pipeline.published_items").await;
    let states: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT state, last_error FROM pipeline.item_states ORDER BY raw_item_id")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(usize::try_from(published).unwrap(), texts.len() + 1, "{states:?}");
    // Everything the views take from an item, and the live stories the ads made.
    let mut everything: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' | ', summary, title, author_label) FROM pipeline.published_items",
    )
    .fetch_all(&db.admin)
    .await
    .unwrap();
    let stories: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(s)::text FROM pipeline.live_stories_at('2026-11-03T12:00:00Z') s",
    )
    .fetch_all(&db.admin)
    .await
    .unwrap();
    assert!(!stories.is_empty());
    everything.extend(stories);
    for row in &everything {
        assert!(!personal().is_match(row), "personal data published: {row}");
    }
}
