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

pub mod given;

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

/// The repo's configuration folder as the tests see it: a copy without the operator's
/// `llm.yaml` (git-ignored, with the live API's settings), so no test can reach the live
/// API whatever the operator wrote. Tests that want the LLM write their own
/// ([`config_with_llm`]).
pub fn config_dir() -> PathBuf {
    static COPY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    COPY.get_or_init(|| {
        let from = std::env::var("OBSERVE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| repo_root().join("config"));
        let to = std::env::temp_dir().join(format!("observe-config-{}", std::process::id()));
        copy_tree(&from, &to, &from.join("llm.yaml"));
        to
    })
    .clone()
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path, skip: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path == skip {
            continue;
        }
        if path.is_dir() {
            copy_tree(&path, &target, skip);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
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

/// A test's database is dropped when the test ends, so the test server's tmpfs holds only
/// the databases of tests still running. Drop can't await: a thread with its own runtime
/// does it, and the test waits for it (a failure is reported, not fatal: the server is
/// thrown away after the run anyway).
impl Drop for TestDb {
    fn drop(&mut self) {
        let name = self.name.clone();
        let dropped = std::thread::spawn(move || -> Result<(), String> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("no runtime: {e}"))?;
            runtime.block_on(async {
                let server = PgPoolOptions::new()
                    .max_connections(1)
                    .connect_with(options("postgres"))
                    .await
                    .map_err(|e| format!("cannot connect: {e}"))?;
                let result = server
                    .execute(format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)").as_str())
                    .await;
                server.close().await;
                result
                    .map(|_| ())
                    .map_err(|e| format!("DROP DATABASE failed: {e}"))
            })
        })
        .join();
        match dropped {
            Ok(Ok(())) => {}
            Ok(Err(why)) => eprintln!("test database {} was not dropped: {why}", self.name),
            Err(panic) => eprintln!(
                "test database {} was not dropped: the dropping thread panicked: {panic:?}",
                self.name
            ),
        }
    }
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

    /// Runs dbmate on this database (`rollback` undoes the newest migration, `up` applies
    /// what is missing), as an operator would.
    pub fn dbmate(&self, command: &str) {
        let out = Command::new("dbmate")
            .args([
                "--url",
                &with_database(&admin_url(), &self.name),
                "--migrations-dir",
            ])
            .arg(migrations_dir())
            .args(["--no-dump-schema", command])
            .output()
            .expect("dbmate must be installed (the rust dev image has it)");
        assert!(
            out.status.success(),
            "dbmate {command} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A pool acting as another group role (`admin_reader`, `ingest_writer`), on demand.
    pub async fn as_role(&self, role: &'static str) -> PgPool {
        role_pool(&self.name, role).await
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

/// The configured pipeline with `understand`, `resolve`, `assemble` and `publish` (which read the
/// understanding) let through (stubs): for tests of earlier stages, which then see
/// canonical items reach the published view without waiting for a person.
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
        .replace(std::sync::Arc::new(PassThrough::new(
            "resolve",
            State::Understood,
            State::Resolved,
        )))
        .unwrap()
        .replace(std::sync::Arc::new(PassThrough::new(
            "assemble",
            State::Resolved,
            State::Assembled,
        )))
        .unwrap()
        .replace(std::sync::Arc::new(PassThrough::new(
            "publish",
            State::Assembled,
            State::Published,
        )))
        .unwrap()
}

/// One request the stand-in received: its headers (lower-case names, with the request line
/// as `@line`, e.g. `GET /v1/messages/batches/b1 HTTP/1.1`) and JSON body.
pub type Recorded = (Vec<(String, String)>, serde_json::Value);

/// A stand-in for the Claude API on a local port: answers each request with the next
/// canned response (status, extra headers, JSON body) and records what it was sent.
pub struct FakeClaude {
    pub url: String,
    pub requests: std::sync::Arc<std::sync::Mutex<Vec<Recorded>>>,
}

pub struct Canned {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: serde_json::Value,
}

impl Canned {
    pub fn ok(body: serde_json::Value) -> Canned {
        Canned {
            status: 200,
            headers: vec![("request-id", "req_test".into())],
            body,
        }
    }

    pub fn status(status: u16, headers: Vec<(&'static str, String)>) -> Canned {
        let kind = match status {
            401 => "authentication_error",
            429 => "rate_limit_error",
            529 => "overloaded_error",
            _ => "api_error",
        };
        Canned {
            status,
            headers,
            body: serde_json::json!({"type": "error", "error": {"type": kind, "message": "canned"}}),
        }
    }
}

/// A Messages API response with `text` as its one text block (after a thinking block, as
/// adaptive thinking returns), and the given usage.
pub fn message(model: &str, text: &str, stop_reason: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": model,
        "content": [{"type": "thinking", "thinking": "", "signature": "sig"}, {"type": "text", "text": text}],
        "stop_reason": stop_reason, "stop_sequence": null,
        "usage": {"input_tokens": 120, "output_tokens": 80, "cache_read_input_tokens": 2000, "cache_creation_input_tokens": 0}
    })
}

/// Answers a request (its headers and JSON body).
pub type Handler = std::sync::Arc<dyn Fn(&Recorded) -> Canned + Send + Sync>;

impl FakeClaude {
    /// Answers each request with the next of `responses` (a 500 when they run out).
    pub async fn start(responses: Vec<Canned>) -> FakeClaude {
        let queue = std::sync::Mutex::new(std::collections::VecDeque::from(responses));
        FakeClaude::serve(std::sync::Arc::new(move |_: &Recorded| {
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Canned::status(500, vec![]))
        }))
        .await
    }

    /// Answers each request with what `handler` says.
    pub async fn serve(handler: Handler) -> FakeClaude {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (seen, handler) = (seen.clone(), handler.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    let (head_end, length) = loop {
                        let n = socket.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                            let length = head
                                .lines()
                                .find_map(|l| {
                                    l.strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            break (end + 4, length);
                        }
                    };
                    while buf.len() < head_end + length {
                        let n = socket.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let line = head.lines().next().unwrap_or("").to_string();
                    let mut headers: Vec<(String, String)> = head
                        .lines()
                        .skip(1)
                        .filter_map(|l| {
                            l.split_once(':')
                                .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
                        })
                        .collect();
                    headers.push(("@line".into(), line));
                    let body = serde_json::from_slice(&buf[head_end..head_end + length])
                        .unwrap_or(serde_json::Value::Null);
                    let request: Recorded = (headers, body);
                    let canned = handler(&request);
                    seen.lock().unwrap().push(request);
                    // A JSON string is sent as it is (JSON lines, e.g. batch results).
                    let body = match &canned.body {
                        serde_json::Value::String(raw) => raw.clone(),
                        other => other.to_string(),
                    };
                    let mut response = format!(
                        "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
                        canned.status,
                        body.len()
                    );
                    for (k, v) in canned.headers {
                        response.push_str(&format!("{k}: {v}\r\n"));
                    }
                    response.push_str("\r\n");
                    response.push_str(&body);
                    socket.write_all(response.as_bytes()).await.unwrap();
                    socket.shutdown().await.unwrap_or(());
                });
            }
        });
        FakeClaude { url, requests }
    }

    pub fn sent(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

/// A copy of the repo's config folder (without the operator's llm.yaml) that a test may edit.
pub fn scratch_config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "config-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    copy_tree(&config_dir(), &dir, &dir.join("no-such-file"));
    dir
}

/// A copy of the repo's config folder with an llm.yaml pointing at `api_url`, for tests
/// of the LLM adapter.
pub fn config_with_llm(name: &str, api_url: &str, cap_usd: f64, retries: u32) -> PathBuf {
    let dir = scratch_config(name);
    std::fs::write(
        dir.join("llm.yaml"),
        format!(
            "version: 1
enabled: true
api_url: {api_url}
api_key_env: OBSERVE_TEST_LLM_KEY
daily_spend_cap_usd: {cap_usd}
refusal_fallback: true
request: {{timeout_seconds: 10, retries: {retries}}}
prices:
  claude-opus-5-5: {{input: 4, output: 20, cache_read: 0.2, cache_write: 5}}
tasks:
  understand: {{model: claude-opus-5-5, effort: low, max_tokens: 4000, prompt: '1', confidence_threshold: 0.7}}
"
        ),
    )
    .unwrap();
    dir
}

/// A stand-in for Places Text Search answering from the corpus's recordings
/// (corpus/places/*.json): the recorded response for the recorded `textQuery`, an empty
/// answer for any other query.
pub async fn fake_places() -> FakeClaude {
    let mut answers = std::collections::HashMap::new();
    for entry in std::fs::read_dir(corpus_dir().join("places")).unwrap() {
        let path = entry.unwrap().path();
        let recording: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        answers.insert(
            recording["request"]["body"]["textQuery"]
                .as_str()
                .unwrap()
                .to_string(),
            recording["response"].clone(),
        );
    }
    FakeClaude::serve(std::sync::Arc::new(move |(_, body): &Recorded| {
        let answer = body["textQuery"]
            .as_str()
            .and_then(|q| answers.get(q).cloned())
            .unwrap_or_else(|| serde_json::json!({}));
        Canned {
            status: 200,
            headers: vec![],
            body: answer,
        }
    }))
    .await
}

/// The recording of a query (corpus/places/<file>.json).
pub fn places_recording(file: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(corpus_dir().join("places").join(file)).unwrap()).unwrap()
}

/// A config folder whose places.yaml calls `places_url` with the test key, and (with
/// `claude_url`) an llm.yaml with the understand and pick_candidate tasks.
pub fn config_with_places(name: &str, places_url: &str, claude_url: Option<&str>) -> PathBuf {
    let dir = match claude_url {
        Some(url) => config_with_llm(name, url, 5.0, 0),
        None => scratch_config(name),
    };
    let places = std::fs::read_to_string(dir.join("places.yaml"))
        .unwrap()
        .replace("https://places.googleapis.com", places_url)
        .replace(
            "service_account_file_env: GOOGLE_SERVICE_ACCOUNT_FILE",
            "service_account_file_env: OBSERVE_TEST_NO_SUCH_VARIABLE",
        )
        .replace(
            "api_key_env: GOOGLE_MAPS_API_KEY",
            "api_key_env: OBSERVE_TEST_PLACES_KEY",
        )
        .replace("retries: 2", "retries: 0");
    std::fs::write(dir.join("places.yaml"), places).unwrap();
    if claude_url.is_some() {
        let mut llm = std::fs::read_to_string(dir.join("llm.yaml")).unwrap();
        llm.push_str(
            "  pick_candidate: {model: claude-opus-5-5, effort: low, max_tokens: 2000, prompt: '1', confidence_threshold: 0.7}\n",
        );
        std::fs::write(dir.join("llm.yaml"), llm).unwrap();
    }
    dir
}
