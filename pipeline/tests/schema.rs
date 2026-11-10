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
