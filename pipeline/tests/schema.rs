//! The pipeline refuses to run on a database behind the migrations it was built for
//! (docs/specs/pipeline-rust.md, "Shared data with the Python side").
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{TestDb, migrations_dir};
use observe_pipeline::schema::{REQUIRED_MIGRATION, SchemaError, check_schema};

#[tokio::test]
async fn a_fully_migrated_database_is_accepted() {
    let db = TestDb::new().await;

    check_schema(&db.pipeline).await.unwrap();
}

#[tokio::test]
async fn a_database_missing_the_newest_migration_is_refused() {
    let db = TestDb::new().await;
    sqlx::query("DELETE FROM public.schema_migrations WHERE version = $1")
        .bind(REQUIRED_MIGRATION)
        .execute(&db.admin)
        .await
        .unwrap();

    let err = check_schema(&db.pipeline).await.unwrap_err();

    assert!(matches!(err, SchemaError::Behind { .. }), "{err}");
    assert!(err.to_string().contains(REQUIRED_MIGRATION), "{err}");
}

#[test]
fn the_required_migration_is_the_newest_one_in_the_repository() {
    let newest = std::fs::read_dir(migrations_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sql"))
        .max()
        .unwrap();

    assert_eq!(newest.split('_').next().unwrap(), REQUIRED_MIGRATION);
}

#[tokio::test]
async fn the_categories_migration_files_the_old_ids_under_news() {
    let db = TestDb::new().await;
    // The database as it was before the groups (every migration from the categories' on
    // undone, newest first), with a real alert in it.
    while db
        .count("SELECT count(*) FROM public.schema_migrations WHERE version = '20261124000000'")
        .await
        > 0
    {
        db.dbmate("rollback");
    }
    db.load_inbox("alerts-20261110").await;
    let clock = common::FakeClock::at(common::soak_now());
    observe_pipeline::intake::intake(&db.pipeline, &clock)
        .await
        .unwrap();
    let item: i64 = sqlx::query_scalar("SELECT min(raw_item_id) FROM pipeline.item_states")
        .fetch_one(&db.admin)
        .await
        .unwrap();
    let answer = |category: &str| {
        serde_json::json!({"category": category, "summary": "Cảnh báo lũ", "mentions": [],
            "status": "ongoing", "needs_location": false})
    };
    sqlx::query(
        "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
             decided_by, confidence, signature, stage_version, understood_at)
         VALUES ($1, 'weather', 'Cảnh báo lũ', '[]', 'ongoing', false, 'human:test', 1, 'sig', 'test', now())",
    )
    .bind(item)
    .execute(&db.admin)
    .await
    .unwrap();
    for (output, by) in [
        (answer("weather"), "human:test"),
        (answer("news/notice"), "human:later"),
    ] {
        sqlx::query(
            "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by, created_at)
             VALUES ('understand', $1, 'sig', $2, $3, now())",
        )
        .bind(item)
        .bind(output)
        .bind(by)
        .execute(&db.admin)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by, created_at)
         VALUES ('same_story', $1, 'pair', '{\"answer\": \"same\"}', 'human:test', now())",
    )
    .bind(item)
    .execute(&db.admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.rules (id, task, kind, scope_kind, match, output, confidence, state, provenance,
             version, created_at, updated_at)
         VALUES ('understand.test', 'understand', 'template', 'global', '{\"regex\": \"lu\"}', $1, 0.9, 'active',
                 '{\"author\": \"human:test\"}', 1, now(), now())",
    )
    .bind(answer("weather"))
    .execute(&db.admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.stories (category, summary, state, placed, first_seen, last_seen, expires_at,
             items, sources, spread, official, stage_version, created_at, updated_at)
         VALUES ('weather', 'Cảnh báo lũ', 'emerging', false, now(), now(), now() + interval '6 hours',
                 1, 1, 0, false, 'test', now(), now())",
    )
    .execute(&db.admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.review_queue (task, raw_item_id, signature, input, reason, suggestion, created_at)
         VALUES ('understand', $1, 'sig', '{}', 'unsure', $2, now())",
    )
    .bind(item)
    .bind(answer("incident"))
    .execute(&db.admin)
    .await
    .unwrap();

    db.dbmate("up");

    let text = |sql: &'static str| async {
        sqlx::query_scalar::<_, String>(sql)
            .fetch_all(&db.admin)
            .await
            .unwrap()
    };
    assert_eq!(
        text("SELECT category FROM pipeline.understandings").await,
        ["news/weather"]
    );
    assert_eq!(
        text("SELECT output->>'category' FROM pipeline.examples WHERE task = 'understand' ORDER BY id").await,
        ["news/weather", "news/notice"]
    );
    assert_eq!(
        text("SELECT output::text FROM pipeline.examples WHERE task = 'same_story'").await,
        [r#"{"answer": "same"}"#]
    );
    assert_eq!(
        text("SELECT output->>'category' FROM pipeline.rules").await,
        ["news/weather"]
    );
    assert_eq!(
        text("SELECT category FROM pipeline.stories").await,
        ["news/weather"]
    );
    assert_eq!(
        text("SELECT suggestion->>'category' FROM pipeline.review_queue").await,
        ["news/incident"]
    );
    // The rest of an answer is left as it was.
    assert_eq!(
        text("SELECT output->>'summary' FROM pipeline.rules").await,
        ["Cảnh báo lũ"]
    );
}

/// Whether `sql` is refused for lack of privileges.
async fn denied(pool: &sqlx::PgPool, sql: &str) -> bool {
    match sqlx::query(sql).execute(pool).await {
        Ok(_) => false,
        Err(err) => {
            assert!(err.to_string().contains("permission denied"), "{sql}: {err}");
            true
        }
    }
}

#[tokio::test]
async fn only_the_admin_role_reads_the_private_schema_and_the_pipeline_only_writes_it() {
    let db = TestDb::new().await;
    db.load_inbox("alerts-20261110").await;
    let clock = common::FakeClock::at(common::soak_now());
    observe_pipeline::intake::intake(&db.pipeline, &clock)
        .await
        .unwrap();
    let item: i64 = sqlx::query_scalar("SELECT min(raw_item_id) FROM pipeline.item_states")
        .fetch_one(&db.admin)
        .await
        .unwrap();
    let write = format!(
        "SELECT private.replace_item_people({item}, 'review', 'human:test', now(),
             '[{{\"name\": \"Anh Tuấn\", \"role\": \"landlord\"}}]',
             '[{{\"person\": 0, \"kind\": \"phone\", \"value\": \"+84900000001\"}},
               {{\"person\": null, \"kind\": \"url\", \"value\": \"https://example.vn/a\"}}]')"
    );
    let reads = [
        "SELECT * FROM private.item_people",
        "SELECT * FROM private.item_contacts",
    ];

    // The pipeline writes through the function, twice: the rows are replaced as a whole.
    sqlx::query(&write).execute(&db.pipeline).await.unwrap();
    sqlx::query(&write).execute(&db.pipeline).await.unwrap();
    for read in reads {
        assert!(denied(&db.pipeline, read).await, "the pipeline read: {read}");
    }
    assert!(denied(&db.pipeline, "DELETE FROM private.item_contacts").await);
    assert!(denied(&db.pipeline, "INSERT INTO private.item_contacts (raw_item_id, kind, value, source, decision, written_at) VALUES (1, 'url', 'x', 'llm', 'x', now())").await);

    let admin = db.as_role("admin_reader").await;
    let people: Vec<(i64, i32, String, String, String)> =
        sqlx::query_as("SELECT raw_item_id, position, name, role, source FROM private.item_people")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(
        people,
        [(item, 0, "Anh Tuấn".into(), "landlord".into(), "review".into())]
    );
    let contacts: Vec<(Option<i32>, String, String)> =
        sqlx::query_as("SELECT person, kind, value FROM private.item_contacts ORDER BY kind")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(
        contacts,
        [
            (Some(0), "phone".into(), "+84900000001".into()),
            (None, "url".into(), "https://example.vn/a".into())
        ]
    );
    assert!(denied(&admin, &write).await, "the admin role only reads");

    // The server and ingestion have nothing on it.
    let ingest = db.as_role("ingest_writer").await;
    for pool in [&db.reader, &ingest] {
        for read in reads {
            assert!(denied(pool, read).await, "{read}");
        }
        assert!(denied(pool, &write).await);
    }
}
