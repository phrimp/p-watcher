//! Slice 2.11, the read model publisher (pipeline spec, "Read model publisher"; system
//! spec, "Read model views"): real corpus items through assembling and publishing, then
//! the views' rows at a chosen time (`pipeline.*_at`, which the `read.*_v1` views call
//! with now()). Expected values are hand-checked against the items.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::{DateTime, Duration, TimeZone, Utc};
use common::given::*;
use common::{TestDb, scratch_config};
use observe_pipeline::clock::Clock;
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
            // An LLM summary that echoes the contact tokens it was shown.
            summary: Some(
                "Sáp nhập Trung tâm Y tế khu vực Phú Mỹ, hỏi đáp qua [số điện thoại 1] hoặc [email 2]",
            ),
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
        ("news/infrastructure", "emerging")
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
    // A summary's numbered tokens are published as plain placeholders.
    let echoed: String = sqlx::query_scalar(
        "SELECT summary FROM pipeline.published_items p JOIN ingest.raw_items r ON r.id = p.raw_item_id
          WHERE r.url LIKE '%' || $1",
    )
    .bind(PHU_MY_TT)
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert_eq!(
        echoed,
        "Sáp nhập Trung tâm Y tế khu vực Phú Mỹ, hỏi đáp qua [số điện thoại] hoặc [email]"
    );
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
            ("places:an-phu".to_string(), 1, "news/infrastructure".to_string()),
            (
                "places:kha-van-can".to_string(),
                1,
                "news/infrastructure".to_string()
            ),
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
        selection: None,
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
        "read.categories_v1",
    ] {
        sqlx::query(&format!("SELECT * FROM {view}"))
            .fetch_all(&db.reader)
            .await
            .unwrap_or_else(|e| panic!("{view}: {e}"));
    }
    for table in [
        "pipeline.published_items",
        "pipeline.items_published_v0",
        "pipeline.categories",
        "ingest.raw_items",
        "private.item_people",
        "private.item_contacts",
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

/// The category list as the server reads it, in the list's order: id, group, labels,
/// colour, shown by default.
async fn published_categories(db: &TestDb) -> Vec<(String, String, String, String, String, bool)> {
    sqlx::query_as(
        r#"SELECT id, "group", label_vi, label_en, colour, shown_by_default FROM read.categories_v1
            ORDER BY position"#,
    )
    .fetch_all(&db.reader)
    .await
    .unwrap()
}

fn category_row(
    id: &str,
    group: &str,
    vi: &str,
    en: &str,
    colour: &str,
    shown: bool,
) -> (String, String, String, String, String, bool) {
    (
        id.into(),
        group.into(),
        vi.into(),
        en.into(),
        colour.into(),
        shown,
    )
}

/// The spec's starting categories (docs/specs/categories.md), but `flagged`'s, which are
/// never published.
const PUBLISHED: [&str; 15] = [
    "news/traffic",
    "news/weather",
    "news/utilities",
    "news/incident",
    "news/notice",
    "news/infrastructure",
    "news/community",
    "news/other",
    "whats_on/event",
    "whats_on/other",
    "classified/rental",
    "classified/job",
    "classified/for_sale",
    "classified/service",
    "classified/other",
];

#[tokio::test]
async fn the_category_list_is_published_with_labels_colours_and_groups() {
    let db = TestDb::new().await;
    scene(&db).await;

    let published = published_categories(&db).await;
    let ids: Vec<&str> = published.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(ids, PUBLISHED);
    // News: the website's labels and pin colours of before the groups; shown by default.
    assert_eq!(
        published[0],
        category_row("news/traffic", "news", "Giao thông", "Traffic", "#dc2626", true)
    );
    assert_eq!(
        published[2],
        category_row(
            "news/utilities",
            "news",
            "Điện nước",
            "Power & water",
            "#d97706",
            true
        )
    );
    // Listings: hidden until a user turns their group on.
    assert_eq!(
        published[10],
        category_row(
            "classified/rental",
            "classified",
            "Cho thuê",
            "For rent",
            "#0891b2",
            false
        )
    );
}

#[tokio::test]
async fn an_edit_removing_a_category_in_use_is_refused_and_the_last_list_stays_published() {
    let db = TestDb::new().await;
    let config = scratch_config("categories");
    let clock = soak_clock();
    let pipeline = pipeline(&config);
    assemble(
        &db,
        &clock,
        &pipeline,
        &[Given::public(GOLDEN, AN_PHU_POSTS[6], "infrastructure", AN_PHU)],
    )
    .await;
    let yaml = config.join("categories.yaml");
    let original = std::fs::read_to_string(&yaml).unwrap();
    let without = |text: &str, id: &str| -> String {
        text.lines()
            .filter(|line| !line.contains(&format!("id: {id},")))
            .map(|line| format!("{line}\n"))
            .collect()
    };
    let republish = |reason: &'static str| {
        let range = observe_pipeline::replay::ReplayRange {
            stage: "publish",
            source_id: None,
            since: clock.now() - Duration::days(365),
            until: None,
            reason,
            selection: None,
        };
        let (pipeline, db, clock) = (&pipeline, &db, &clock);
        async move {
            observe_pipeline::replay::replay(pipeline, &db.pipeline, &range, clock)
                .await
                .unwrap();
            pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
        }
    };

    // A category nothing uses goes: the running pipeline takes the edit within a minute,
    // and the next item published publishes the list.
    let fewer = without(&original, "classified/service");
    std::fs::write(&yaml, &fewer).unwrap();
    clock.advance(Duration::minutes(2));
    republish("categories edited").await;
    let before: Vec<_> = PUBLISHED
        .iter()
        .copied()
        .filter(|id| *id != "classified/service")
        .collect();
    let published = published_categories(&db).await;
    assert_eq!(published.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), before);

    // Removing news/infrastructure, which the An Phú story and its understanding use, is
    // refused, with the rest of that edit: the last valid list stays.
    std::fs::write(
        &yaml,
        without(&fewer, "news/infrastructure")
            .replace("label_vi: Giao thông,", "label_vi: Giao thông đô thị,"),
    )
    .unwrap();
    clock.advance(Duration::minutes(2));
    republish("categories edited again").await;
    assert_eq!(published_categories(&db).await, published);
}

#[tokio::test]
async fn the_category_list_is_published_when_the_publisher_starts_before_any_item() {
    let db = TestDb::new().await;
    let pipeline = observe_pipeline::Pipeline::with_config(&scratch_config("no-items")).unwrap();

    // No item anywhere: the workers find nothing to do.
    pipeline
        .run_until_idle(&db.pipeline, &soak_clock())
        .await
        .unwrap();

    let published = published_categories(&db).await;
    assert_eq!(
        published.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
        PUBLISHED
    );
}

/// Writes the config's categories.yaml without the category `id`.
fn remove_category(config: &std::path::Path, id: &str) {
    let yaml = config.join("categories.yaml");
    let text: String = std::fs::read_to_string(&yaml)
        .unwrap()
        .lines()
        .filter(|line| !line.contains(&format!("id: {id},")))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&yaml, text).unwrap();
}

#[tokio::test]
async fn a_category_an_open_question_suggests_cannot_leave_the_list() {
    let db = TestDb::new().await;
    let config = scratch_config("suggested");
    let clock = soak_clock();
    let pipeline = pipeline(&config);
    let ids = assemble(
        &db,
        &clock,
        &pipeline,
        &[Given::public(GOLDEN, AN_PHU_POSTS[6], "infrastructure", AN_PHU)],
    )
    .await;
    // An open understand question whose LLM suggestion files an item as an event.
    sqlx::query(
        "INSERT INTO pipeline.review_queue (task, raw_item_id, signature, input, reason, suggestion, created_at)
         VALUES ('understand', $1, 'sig', '{}', 'unsure', '{\"category\": \"whats_on/event\"}', now())",
    )
    .bind(ids[0])
    .execute(&db.admin)
    .await
    .unwrap();

    remove_category(&config, "whats_on/event");
    clock.advance(Duration::minutes(2));
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let ids: Vec<String> = published_categories(&db).await.into_iter().map(|c| c.0).collect();
    assert_eq!(ids, PUBLISHED);
}

#[tokio::test]
async fn a_failed_check_of_the_categories_in_use_fails_no_item_and_keeps_the_list() {
    let db = TestDb::new().await;
    let config = scratch_config("check-fails");
    let clock = soak_clock();
    let pipeline = pipeline(&config);
    let ids = assemble(
        &db,
        &clock,
        &pipeline,
        &[Given::public(GOLDEN, AN_PHU_POSTS[6], "infrastructure", AN_PHU)],
    )
    .await;
    // The check can't read the examples (a broken grant, say): it fails.
    sqlx::query("REVOKE SELECT ON pipeline.examples FROM pipeline_writer")
        .execute(&db.admin)
        .await
        .unwrap();
    remove_category(&config, "classified/service");
    clock.advance(Duration::minutes(2));
    let range = observe_pipeline::replay::ReplayRange {
        stage: "publish",
        source_id: None,
        since: clock.now() - Duration::days(365),
        until: None,
        reason: "publish again",
        selection: None,
    };
    observe_pipeline::replay::replay(&pipeline, &db.pipeline, &range, &clock)
        .await
        .unwrap();
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // The item went on; the list stays as it was until the check can run.
    assert_eq!(item_state(&db, ids[0]).await, "published");
    let ids: Vec<String> = published_categories(&db).await.into_iter().map(|c| c.0).collect();
    assert_eq!(ids, PUBLISHED);

    // Fixed: the check runs again a minute later, and the edit is taken.
    sqlx::query("GRANT SELECT ON pipeline.examples TO pipeline_writer")
        .execute(&db.admin)
        .await
        .unwrap();
    clock.advance(Duration::minutes(2));
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let ids: Vec<String> = published_categories(&db).await.into_iter().map(|c| c.0).collect();
    assert_eq!(ids.len(), PUBLISHED.len() - 1);
    assert!(!ids.contains(&"classified/service".to_string()));
}

#[tokio::test]
async fn an_item_flagged_on_a_replay_leaves_its_story_and_a_story_left_empty_is_removed() {
    let db = TestDb::new().await;
    let ids = scene(&db).await;
    let (kha_van_can_post, an_phu_first, an_phu_second) = (ids[0], ids[1], ids[2]);
    let live = live_stories(&db, at(5, 13)).await;
    let (kha_van_can, an_phu) = (live[0].story_id, live[1].story_id);

    // An operator adds spam patterns that happen to match the first An Phú post (the
    // story's earliest) and the Kha Vạn Cân post; only those two go through the gate again.
    let config = scratch_config("flag-on-replay");
    let quality = config.join("quality.yaml");
    let text = std::fs::read_to_string(&quality).unwrap();
    std::fs::write(
        &quality,
        text.replace(
            "spam:\n",
            "spam:\n  - name: test_one\n    pattern: '\\btang toc thi cong\\b'\n    category: flagged/spam\n  \
             - name: test_two\n    pattern: '\\bkha van can\\b'\n    category: flagged/spam\n",
        )
        .replace("scope_hints:\n", "scope_hints:\n  - '\\ban phu\\b'\n"),
    )
    .unwrap();
    let mut pipeline = observe_pipeline::Pipeline::with_config(&config).unwrap();
    for (name, from, to) in [
        (
            "dedupe",
            observe_pipeline::State::Accepted,
            observe_pipeline::State::Canonical,
        ),
        (
            "understand",
            observe_pipeline::State::Canonical,
            observe_pipeline::State::Understood,
        ),
        (
            "resolve",
            observe_pipeline::State::Understood,
            observe_pipeline::State::Resolved,
        ),
    ] {
        pipeline = pipeline
            .replace(std::sync::Arc::new(observe_pipeline::stages::PassThrough::new(
                name, from, to,
            )))
            .unwrap();
    }
    // The An Phú post as if it weren't published yet (only assembled into the story): its
    // story still changes when it leaves.
    sqlx::query("DELETE FROM pipeline.published_items WHERE raw_item_id = $1")
        .bind(an_phu_first)
        .execute(&db.admin)
        .await
        .unwrap();
    sqlx::query("UPDATE pipeline.item_states SET state = 'normalized' WHERE raw_item_id = ANY($1)")
        .bind([an_phu_first, kha_van_can_post])
        .execute(&db.admin)
        .await
        .unwrap();
    let clock = soak_clock();
    clock.advance(Duration::hours(1));
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    assert_eq!(item_state(&db, an_phu_first).await, "flagged");
    assert_eq!(item_state(&db, kha_van_can_post).await, "flagged");
    // The An Phú story is the second post's now: its category and summary, one link.
    let live = live_stories(&db, at(5, 13)).await;
    let ids_live: Vec<i64> = live.iter().map(|s| s.story_id).collect();
    assert!(!ids_live.contains(&kha_van_can), "{ids_live:?}");
    let an_phu_now = live.iter().find(|s| s.story_id == an_phu).unwrap();
    assert_eq!(
        (an_phu_now.category.as_str(), an_phu_now.summary.as_str()),
        ("news/infrastructure", "Tóm tắt tin 1609019194570853")
    );
    assert_eq!(an_phu_now.links.as_array().unwrap().len(), 1);
    assert_eq!(stories_of(&db, &[an_phu_second]).await, [Some(an_phu)]);
    for id in [an_phu_first, kha_van_can_post] {
        let published = db
            .count(&format!(
                "SELECT count(*) FROM pipeline.published_items WHERE raw_item_id = {id}"
            ))
            .await;
        assert_eq!(published, 0);
    }
    // Clients syncing since the replay hear of both.
    let changes: Vec<(i64, String)> = sqlx::query_as(
        "SELECT story_id, kind FROM pipeline.story_changes WHERE changed_at > $1 ORDER BY story_id",
    )
    .bind(common::soak_now())
    .fetch_all(&db.admin)
    .await
    .unwrap();
    let mut want = vec![
        (kha_van_can, "removed".to_string()),
        (an_phu, "updated".to_string()),
    ];
    want.sort();
    assert_eq!(changes, want);
}

#[tokio::test]
async fn an_understanding_of_a_group_never_published_is_neither_assembled_nor_published() {
    let db = TestDb::new().await;
    let clock = soak_clock();
    let config = scratch_config("never-published");
    // Real posts with a stored flagged understanding (as a reviewer or rule might have
    // given before understand/5), through the real assembler…
    let ids = assemble(
        &db,
        &clock,
        &pipeline(&config),
        &[
            Given::public(GOLDEN, AN_PHU_POSTS[6], "flagged/scam", AN_PHU),
            Given::public(GOLDEN, AN_PHU_POSTS[7], "flagged/spam", AN_PHU),
        ],
    )
    .await;
    // …and the second one handed to the publisher as if assembled.
    sqlx::query(
        "UPDATE pipeline.item_states SET state = 'assembled', last_error = NULL, retry_at = NULL, attempts = 0 WHERE raw_item_id = $1",
    )
    .bind(ids[1])
    .execute(&db.admin)
    .await
    .unwrap();
    let publish_only = pipeline(&config)
        .replace(std::sync::Arc::new(observe_pipeline::stages::PassThrough::new(
            "assemble",
            observe_pipeline::State::Resolved,
            observe_pipeline::State::Assembled,
        )))
        .unwrap();
    publish_only.run_until_idle(&db.pipeline, &clock).await.unwrap();
    let (assembled, published) = (vec![ids[0]], vec![ids[1]]);

    for (id, stage) in [(assembled[0], "resolved"), (published[0], "assembled")] {
        let (state, error): (String, Option<String>) =
            sqlx::query_as("SELECT state, last_error FROM pipeline.item_states WHERE raw_item_id = $1")
                .bind(id)
                .fetch_one(&db.admin)
                .await
                .unwrap();
        assert!(
            (state.as_str() == stage || state == "dead")
                && error.as_deref().unwrap_or_default().contains("never published"),
            "{id}: {state} {error:?}"
        );
    }
    assert_eq!(db.count("SELECT count(*) FROM pipeline.story_items").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.published_items").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 0);
}

#[tokio::test]
async fn a_listings_published_summary_has_no_link_or_handle_while_news_keeps_its_own() {
    // understand/5's check refuses such a summary; this is the publisher's second line of
    // defence, on summaries stored as given (a person's or rule's, or from before the check).
    let db = TestDb::new().await;
    let items = [
        Given {
            status: "info",
            summary: Some(
                "Phòng trọ có máy lạnh cho thuê ở phường Bình Thạnh, xem https://example.vn/phong-tro hoặc zalo.me/phongtrolan, nhắn @phongtro_lan, gọi 0900 000 041",
            ),
            ..Given::public(GOLDEN, PHU_MY_TN, "classified/rental", NO_PLACE)
        },
        Given {
            status: "info",
            summary: Some("Sáp nhập Trung tâm Y tế khu vực Phú Mỹ, chi tiết tại https://example.vn/sap-nhap"),
            ..Given::public(GOLDEN, PHU_MY_TT, "notice", NO_PLACE)
        },
    ];
    let ids = assemble(
        &db,
        &soak_clock(),
        &pipeline(&scratch_config("listing-scrub")),
        &items,
    )
    .await;

    let summary = |id: i64| {
        let pool = db.admin.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT summary FROM pipeline.published_items WHERE raw_item_id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        summary(ids[0]).await,
        "Phòng trọ có máy lạnh cho thuê ở phường Bình Thạnh, xem hoặc, nhắn, gọi [số điện thoại]"
    );
    assert_eq!(
        summary(ids[1]).await,
        "Sáp nhập Trung tâm Y tế khu vực Phú Mỹ, chi tiết tại https://example.vn/sap-nhap"
    );
}
