//! Test harness: a fresh, migrated database per test, and the real-data corpus.
//!
//! The database server is the test stack's throwaway Postgres + PostGIS (`make test-rust`);
//! `DATABASE_ADMIN_URL` names it. Once per test binary, a template database is created and
//! migrated with dbmate (the same migrations as production); each test then gets its own
//! copy of the template, so tests run in parallel and never see each other's rows. The
//! databases are left behind: the test stack's Postgres lives on tmpfs and is thrown away
//! after the run.
//!
//! Pools act as group roles (`SET ROLE`), so privileges are checked as for the login users:
//! `pipeline` as pipeline_writer, `reader` as read_reader. `admin` is the superuser, used
//! only to play the inbox (ingestion's part) and to inspect.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Duration, TimeZone, Utc};
use observe_pipeline::clock::Clock;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Executor, PgPool};
use tokio::sync::OnceCell;

const DEFAULT_ADMIN_URL: &str = "postgres://postgres:postgres@postgres:5432/postgres?sslmode=disable";

static TEMPLATE: OnceCell<String> = OnceCell::const_new();
// CREATE DATABASE ... TEMPLATE fails while another session uses the template, and copying
// counts as using it: one copy at a time per test binary.
static COPY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct TestDb {
    pub name: String,
    pub admin: PgPool,
    pub pipeline: PgPool,
    pub reader: PgPool,
}

fn admin_url() -> String {
    std::env::var("DATABASE_ADMIN_URL").unwrap_or_else(|_| DEFAULT_ADMIN_URL.to_string())
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

pub fn migrations_dir() -> PathBuf {
    std::env::var("OBSERVE_MIGRATIONS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root().join("db").join("migrations"))
}

pub fn config_dir() -> PathBuf {
    std::env::var("OBSERVE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root().join("config"))
}

/// The private corpus, when the test stack mounts it (`OBSERVE_CORPUS_LOCAL`).
pub fn corpus_local_dir() -> Option<PathBuf> {
    std::env::var("OBSERVE_CORPUS_LOCAL")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.join("manifest.yaml").exists())
}

pub fn corpus_dir() -> PathBuf {
    std::env::var("OBSERVE_CORPUS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root().join("corpus"))
}

/// The admin URL with its database part replaced: dbmate takes a URL, not options.
fn with_database(url: &str, database: &str) -> String {
    let scheme_end = url.find("://").map(|i| i + 3).unwrap();
    let path_start = url[scheme_end..].find('/').map(|i| i + scheme_end).unwrap();
    let query = url[path_start..]
        .find('?')
        .map(|i| &url[path_start + i..])
        .unwrap_or("");
    format!("{}/{database}{query}", &url[..path_start])
}

fn unique_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("{prefix}_{}_{nanos:x}_{n}", std::process::id())
}

fn options(database: &str) -> PgConnectOptions {
    admin_url()
        .parse::<PgConnectOptions>()
        .unwrap()
        .database(database)
        .disable_statement_logging()
}

async fn admin_pool(database: &str) -> PgPool {
    PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options(database))
        .await
        .unwrap()
}

async fn role_pool(database: &str, role: &'static str) -> PgPool {
    PgPoolOptions::new()
        .max_connections(8)
        .after_connect(move |conn, _meta| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {role}").as_str()).await?;
                Ok(())
            })
        })
        .connect_with(options(database))
        .await
        .unwrap()
}

async fn template() -> String {
    TEMPLATE
        .get_or_init(|| async {
            let name = unique_name("pipeline_tmpl");
            let server = admin_pool("postgres").await;
            server
                .execute(format!("CREATE DATABASE \"{name}\"").as_str())
                .await
                .unwrap();
            server.close().await;
            let url = with_database(&admin_url(), &name);
            let out = Command::new("dbmate")
                .args(["--url", &url, "--migrations-dir"])
                .arg(migrations_dir())
                .args(["--no-dump-schema", "up"])
                .output()
                .expect("dbmate must be installed (the rust dev image has it)");
            assert!(
                out.status.success(),
                "dbmate up failed:\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            name
        })
        .await
        .clone()
}

impl TestDb {
    pub async fn new() -> TestDb {
        let template = template().await;
        let name = unique_name("pipeline_test");
        {
            let _guard = COPY_LOCK.lock().await;
            let server = admin_pool("postgres").await;
            server
                .execute(format!("CREATE DATABASE \"{name}\" TEMPLATE \"{template}\"").as_str())
                .await
                .unwrap();
            server.close().await;
        }
        TestDb {
            admin: admin_pool(&name).await,
            pipeline: role_pool(&name, "pipeline_writer").await,
            reader: role_pool(&name, "read_reader").await,
            name,
        }
    }

    /// Plays ingestion: inserts the fixture's inbox rows, as they were stored live.
    pub async fn load_inbox(&self, fixture: &str) -> usize {
        let path = corpus_dir().join("inbox").join(format!("{fixture}.jsonl"));
        let text = std::fs::read_to_string(&path).unwrap();
        let mut count = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            self.insert_raw_item(&row).await;
            count += 1;
        }
        count
    }

    /// One inbox row from its JSON columns (all ingest.raw_items columns but id/payload).
    pub async fn insert_raw_item(&self, row: &serde_json::Value) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO ingest.raw_items (schema_version, source_id, item_kind, external_id,
                 parent_external_id, url, title, text, published_at, published_at_estimated,
                 author_label, engagement, media_urls, fetched_at, content_hash, version,
                 first_seen_at)
             SELECT schema_version, source_id, item_kind, external_id, parent_external_id, url,
                    title, text, published_at, published_at_estimated, author_label, engagement,
                    media_urls, fetched_at, content_hash, version, first_seen_at
               FROM jsonb_populate_record(NULL::ingest.raw_items, $1)
             RETURNING id",
        )
        .bind(row)
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }

    pub async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.admin).await.unwrap()
    }
}

/// The soak fixture's time frame: after its newest row, as a worker would see it.
pub fn soak_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 10, 9, 0, 0).unwrap()
}

pub struct FakeClock(Mutex<DateTime<Utc>>);

impl FakeClock {
    pub fn at(now: DateTime<Utc>) -> FakeClock {
        FakeClock(Mutex::new(now))
    }

    pub fn now_minus(&self, by: Duration) -> DateTime<Utc> {
        self.now() - by
    }

    pub fn now_rfc3339(&self) -> String {
        self.now().to_rfc3339()
    }

    pub fn advance(&self, by: Duration) {
        let mut now = self.0.lock().unwrap();
        *now += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

/// The configured pipeline with `understand` let through (a stub): for tests of earlier
/// stages, which then see canonical items reach the published view without waiting for a
/// person.
pub fn pipeline_without_understanding(config_dir: &std::path::Path) -> observe_pipeline::Pipeline {
    use observe_pipeline::State;
    use observe_pipeline::stages::PassThrough;
    observe_pipeline::Pipeline::with_config(config_dir)
        .unwrap()
        .replace(std::sync::Arc::new(PassThrough::new(
            "understand",
            State::Canonical,
            State::Understood,
        )))
        .unwrap()
}
