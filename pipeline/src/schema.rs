//! The database schema check: the pipeline runs only on a database migrated at least up to
//! the newest migration this build knows (dbmate owns the schema; the pipeline never
//! changes it). A test keeps [`REQUIRED_MIGRATION`] equal to the newest file in
//! `db/migrations`.

use sqlx::PgPool;

pub const REQUIRED_MIGRATION: &str = "20261112040000";

#[derive(Debug, thiserror::Error)]
pub enum SchemaError {
    #[error(
        "the database is migrated up to {applied}, but this build needs {required}: run the migrations (make db-migrate)"
    )]
    Behind { applied: String, required: &'static str },
    #[error("cannot read the applied migrations: {0}")]
    Database(#[from] sqlx::Error),
}

pub async fn check_schema(pool: &PgPool) -> Result<(), SchemaError> {
    let applied: Option<String> = sqlx::query_scalar("SELECT max(version) FROM public.schema_migrations")
        .fetch_one(pool)
        .await?;
    let applied = applied.unwrap_or_default();
    // Versions are fixed-width timestamps (YYYYMMDDhhmmss): text order is time order.
    if applied.as_str() < REQUIRED_MIGRATION {
        return Err(SchemaError::Behind {
            applied,
            required: REQUIRED_MIGRATION,
        });
    }
    Ok(())
}
