//! Seam 1 (docs/specs/pipeline.md, Testing Decisions), slice 2.9: the story assembler stage
//! on real corpus items (normalized by the real normalizer), given the understanding and
//! resolved places under test, with the LLM's same-story answers from a local stand-in
//! (common::FakeClaude).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::{DateTime, Duration, Utc};
use common::given::*;
use common::{TestDb, scratch_config};
use observe_pipeline::review;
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
        summary: None,
        as_given: false,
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
        selection: None,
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
        selection: None,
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

#[tokio::test]
async fn a_story_filed_under_an_old_bare_id_keeps_its_lifetime_and_takes_its_news_items() {
    // A pipeline built before the groups, still running while the migration ran, stores
    // `infrastructure`; the next post of the works comes filed as `news/infrastructure`.
    let db = TestDb::new().await;
    let config = scratch_config("bare-ids");
    let clock = soak_clock();
    let items = [
        Given {
            as_given: true,
            ..Given::public(GOLDEN, AN_PHU_POSTS[6], "infrastructure", AN_PHU)
        },
        Given::public(GOLDEN, AN_PHU_POSTS[7], "news/infrastructure", AN_PHU),
    ];
    let ids = assemble(&db, &clock, &pipeline(&config), &items).await;

    let stories = stories_of(&db, &ids).await;
    assert_eq!(stories[0], stories[1], "one story");
    // Infrastructure's 3 days, not news/other's 24 h.
    let s = story(&db, stories[0].unwrap()).await;
    assert_eq!(s.expires_at - s.last_seen, Duration::days(3));
}

/// What is published of the story, as (raw item, story) pairs.
async fn published(db: &TestDb) -> Vec<(i64, Option<i64>)> {
    sqlx::query_as("SELECT raw_item_id, story_id FROM pipeline.published_items ORDER BY raw_item_id")
        .fetch_all(&db.admin)
        .await
        .unwrap()
}

#[tokio::test]
async fn an_edited_article_takes_over_its_earlier_versions_story() {
    // Thanh Niên edits a headline: ingestion stores version 2, understood under another
    // news category than the first.
    let db = TestDb::new().await;
    let config = scratch_config("edited");
    let clock = soak_clock();
    let pipeline = pipeline(&config);
    let first = Given::public(GOLDEN, "185261105162650056.htm", "news/other", NO_PLACE);
    let ids = assemble(&db, &clock, &pipeline, std::slice::from_ref(&first)).await;
    let story_id = stories_of(&db, &ids).await[0].unwrap();

    let second = Given::public(GOLDEN, "185261105162650056.htm", "news/community", NO_PLACE);
    let v2 = assemble_rows(
        &db,
        &clock,
        &pipeline,
        std::slice::from_ref(&second),
        &[edition(&second, 2)],
    )
    .await[0];

    // One story, now told by the new version; the first left it and its publication.
    assert_eq!(stories_of(&db, &[ids[0], v2]).await, [None, Some(story_id)]);
    assert_eq!(joined_by(&db, ids[0]).await, "superseded");
    assert_eq!(joined_by(&db, v2).await, "version");
    assert_eq!(published(&db).await, [(v2, Some(story_id))]);
    assert_eq!(db.count("SELECT count(*) FROM pipeline.stories").await, 1);
    let (category, items): (String, i32) =
        sqlx::query_as("SELECT category, items FROM pipeline.stories WHERE id = $1")
            .bind(story_id)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!((category.as_str(), items), ("news/community", 1));
}

#[tokio::test]
async fn an_earlier_version_assembled_after_the_edited_one_is_neither_in_a_story_nor_published() {
    // Version 1 retried, or replayed, after version 2 went through.
    let db = TestDb::new().await;
    let config = scratch_config("edited-late");
    let clock = soak_clock();
    let pipeline = pipeline(&config);
    let given = Given::public(GOLDEN, "185261105162650056.htm", "news/other", NO_PLACE);
    let v2 = assemble_rows(
        &db,
        &clock,
        &pipeline,
        std::slice::from_ref(&given),
        &[edition(&given, 2)],
    )
    .await[0];
    let v1 = assemble(&db, &clock, &pipeline, std::slice::from_ref(&given)).await[0];

    let story_id = stories_of(&db, &[v2]).await[0];
    assert!(story_id.is_some());
    assert_eq!(stories_of(&db, &[v1]).await, [None]);
    assert_eq!(joined_by(&db, v1).await, "superseded");
    assert_eq!(published(&db).await, [(v2, story_id)]);
    assert_eq!(item_state(&db, v1).await, "published");
}

#[test]
fn a_phone_at_the_cut_of_the_text_a_same_story_question_shows_is_dropped_whole() {
    // The real first An Phú post, repeated to past the 600 characters a question shows,
    // with reserved numbers (+84 9000 000xx) around the cut.
    let post =
        "Nút Giao An Phú 3.400 Tỷ Sau Nhiều Lần Trễ Hẹn Hiện Thi Công Ra Sao? Nguy Cơ Thành Điểm Nghẽn ";
    let token = regex::Regex::new(r"\[số điện thoại \d+\]").unwrap();
    for lead in 585..600 {
        let filler: String = post.chars().cycle().take(lead).collect();
        let text = format!("{filler} 0900 000 031 0900 000 032 Zalo 0900 000 033");
        let shown = observe_pipeline::assemble::shown_text(&text);
        assert!(shown.chars().count() <= 600, "{lead}");
        assert!(
            !shown.contains("0900") && !shown.contains("000 03"),
            "{lead}: {shown}"
        );
        assert_eq!(
            shown.matches("[số").count(),
            token.find_iter(&shown).count(),
            "{lead}: {shown}"
        );
        assert!(!shown.ends_with("[số"), "{lead}");
    }
}
