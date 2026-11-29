//! The LLM adapter (pipeline spec, "LLM adapter (Claude API)"): the fallback after the
//! rules, answering the understand task through the Claude Messages API.
//!
//! - [`LlmSettings`]: `config/llm.yaml`, every value required (no built-in model, effort,
//!   threshold, cap or price). The API key comes from the environment variable it names.
//! - [`ClaudeClient`]: HTTP to the Messages API (Rust has no official Anthropic SDK), as the
//!   API documents it: `x-api-key`, `anthropic-version`, retries of 408/409/429/5xx/529 and
//!   connection errors with backoff honouring `retry-after`.
//! - [`understand_request`] / [`parse_understanding`]: the versioned prompt as a cached
//!   system block, the item (masked) as data inside `<item>`, a JSON-schema structured
//!   output, and the checks every answer goes through before it is used.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::{ConfigFileError, decode_yaml, settings_hash};
use crate::normalize::fold;
use crate::understanding::{Mention, ROLES, STATUSES, Understanding};

/// The Messages API version this client speaks (checked against the API docs when written).
pub const API_VERSION: &str = "2026-10-21";
/// The beta header of the server-side refusal fallback's `"default"` form.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// The time allowed to send a batch or read its results (up to 100,000 requests or 256 MB
/// each way), when the settings' own timeout is shorter: a property of the transfer, not a
/// tuning value.
const BATCH_TIMEOUT: Duration = Duration::from_secs(600);
/// Longest wait honoured from a `retry-after` header.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    version: u32,
    enabled: bool,
    api_url: String,
    api_key_env: String,
    daily_spend_cap_usd: f64,
    refusal_fallback: bool,
    request: RequestSettings,
    prices: BTreeMap<String, Prices>,
    tasks: BTreeMap<String, TaskSettings>,
    /// Optional: batch replays (`observe-pipeline batch`); without it they are refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<BatchSettings>,
}

/// Batch replays through the Message Batches API.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchSettings {
    /// What a batch call costs as a share of the same call's price (0.5: half price).
    pub price_share: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequestSettings {
    pub timeout_seconds: u64,
    pub retries: u32,
}

/// US$ per million tokens.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Prices {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSettings {
    pub model: String,
    pub effort: String,
    pub max_tokens: u32,
    pub prompt: String,
    pub confidence_threshold: f64,
}

/// The tasks llm.yaml may add to `understand`: the place resolver's pick among Places
/// candidates, the story assembler's same-story judgement, and the learner's rule writing.
pub const OPTIONAL_TASKS: [&str; 3] = ["pick_candidate", "same_story", "write_rule"];

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[derive(Debug, thiserror::Error)]
pub enum LlmConfigError {
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
    #[error("cannot read the prompt {path}: {source}")]
    Prompt { path: PathBuf, source: std::io::Error },
}

/// The settings, checked, with the understand prompt read.
#[derive(Debug, Clone)]
pub struct LlmSettings {
    pub enabled: bool,
    pub api_url: String,
    pub api_key_env: String,
    pub daily_spend_cap_usd: f64,
    pub refusal_fallback: bool,
    pub request: RequestSettings,
    pub prices: BTreeMap<String, Prices>,
    pub understand: TaskSettings,
    pub understand_prompt: String,
    /// The optional tasks llm.yaml has ([`OPTIONAL_TASKS`]): each one's settings and
    /// prompt. A task missing here goes straight to a person.
    pub optional: BTreeMap<String, (TaskSettings, String)>,
    /// The batch section, when llm.yaml has one.
    pub batch: Option<BatchSettings>,
    /// Hash of the parsed settings and the prompts (recorded on every call).
    pub hash: String,
    /// config/llm.yaml: prompts are read from its folder's `prompts/`.
    pub path: PathBuf,
}

/// What the LLM settings file says now: on, or off and why.
#[derive(Debug, Clone)]
pub enum LlmState {
    On(Box<LlmSettings>),
    Off(String),
}

impl LlmSettings {
    /// `path` is config/llm.yaml; prompts are read from its folder's `prompts/`.
    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<LlmSettings, LlmConfigError> {
        let file: SettingsFile = decode_yaml(path, bytes)?;
        let invalid = |problem: String| LlmConfigError::Invalid {
            path: path.to_path_buf(),
            problem,
        };
        if file.version != 1 {
            return Err(invalid("version must be 1".into()));
        }
        if file.api_url.trim().is_empty() || file.api_key_env.trim().is_empty() {
            return Err(invalid("api_url and api_key_env must be set".into()));
        }
        if file.daily_spend_cap_usd.is_nan() || file.daily_spend_cap_usd < 0.0 {
            return Err(invalid("daily_spend_cap_usd must be 0 or more".into()));
        }
        if file.request.timeout_seconds == 0 {
            return Err(invalid("request.timeout_seconds must be at least 1".into()));
        }
        let understand = file
            .tasks
            .get("understand")
            .cloned()
            .ok_or_else(|| invalid("tasks.understand is missing".into()))?;
        for (task, settings) in &file.tasks {
            if !EFFORTS.contains(&settings.effort.as_str()) {
                return Err(invalid(format!(
                    "tasks.{task}.effort must be one of {}",
                    EFFORTS.join(", ")
                )));
            }
            if !(0.0..=1.0).contains(&settings.confidence_threshold) {
                return Err(invalid(format!(
                    "tasks.{task}.confidence_threshold must be between 0 and 1"
                )));
            }
            if settings.max_tokens == 0
                || settings.model.trim().is_empty()
                || settings.prompt.trim().is_empty()
            {
                return Err(invalid(format!(
                    "tasks.{task}: model, prompt and max_tokens must be set"
                )));
            }
            if !file.prices.contains_key(&settings.model) {
                return Err(invalid(format!(
                    "tasks.{task}.model {} has no prices",
                    settings.model
                )));
            }
            if !is_version_name(&settings.prompt) {
                return Err(invalid(format!(
                    "tasks.{task}.prompt must be a version name, not a path"
                )));
            }
        }
        if let Some(batch) = file.batch
            && !(batch.price_share > 0.0 && batch.price_share <= 1.0)
        {
            return Err(invalid(
                "batch.price_share must be more than 0 and at most 1".into(),
            ));
        }
        for (model, prices) in &file.prices {
            let all = [prices.input, prices.output, prices.cache_read, prices.cache_write];
            if all.iter().any(|p| p.is_nan() || *p < 0.0) {
                return Err(invalid(format!("prices.{model}: every price must be 0 or more")));
            }
        }
        let understand_prompt = read_prompt(path, "understand", &understand.prompt)?;
        check_understand_prompt(&understand.prompt, &understand_prompt).map_err(invalid)?;
        let mut optional = BTreeMap::new();
        for (name, task) in &file.tasks {
            if name == "understand" {
                continue;
            }
            if !OPTIONAL_TASKS.contains(&name.as_str()) {
                return Err(invalid(format!(
                    "tasks.{name}: no such task (understand, {})",
                    OPTIONAL_TASKS.join(", ")
                )));
            }
            optional.insert(
                name.clone(),
                (task.clone(), read_prompt(path, name, &task.prompt)?),
            );
        }
        let mut prompts = vec![understand_prompt.as_bytes()];
        prompts.extend(optional.values().map(|(_, prompt)| prompt.as_bytes()));
        let hash = settings_hash(path, &file, &prompts)?;
        Ok(LlmSettings {
            enabled: file.enabled,
            api_url: file.api_url.trim_end_matches('/').to_string(),
            api_key_env: file.api_key_env,
            daily_spend_cap_usd: file.daily_spend_cap_usd,
            refusal_fallback: file.refusal_fallback,
            request: file.request,
            prices: file.prices,
            understand,
            understand_prompt,
            optional,
            batch: file.batch,
            hash,
            path: path.to_path_buf(),
        })
    }

    /// The same settings with the understand task's model, effort or prompt version
    /// replaced (for `llm eval`), checked as the file's own values are.
    pub fn with_understand(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<LlmSettings, LlmConfigError> {
        let invalid = |problem: String| LlmConfigError::Invalid {
            path: self.path.clone(),
            problem,
        };
        let mut task = self.understand.clone();
        if let Some(model) = model {
            if !self.prices.contains_key(model) {
                return Err(invalid(format!("model {model} has no prices in llm.yaml")));
            }
            task.model = model.to_string();
        }
        if let Some(effort) = effort {
            if !EFFORTS.contains(&effort) {
                return Err(invalid(format!("effort must be one of {}", EFFORTS.join(", "))));
            }
            task.effort = effort.to_string();
        }
        if let Some(prompt) = prompt {
            if !is_version_name(prompt) {
                return Err(invalid("the prompt must be a version name, not a path".into()));
            }
            task.prompt = prompt.to_string();
        }
        if model.is_none() && effort.is_none() && prompt.is_none() {
            // Nothing replaced: the same settings, and the same hash as the stage records.
            return Ok(self.clone());
        }
        let understand_prompt = read_prompt(&self.path, "understand", &task.prompt)?;
        check_understand_prompt(&task.prompt, &understand_prompt).map_err(invalid)?;
        let hash = settings_hash(&self.path, &(&self.hash, &task), &[understand_prompt.as_bytes()])?;
        Ok(LlmSettings {
            understand: task,
            understand_prompt,
            hash,
            ..self.clone()
        })
    }

    /// The state for the stage: an invalid file switches the LLM off, never on guesses.
    pub fn state(path: &Path, bytes: Vec<u8>) -> LlmState {
        match LlmSettings::from_bytes(path, bytes) {
            Ok(settings) if settings.enabled => LlmState::On(Box::new(settings)),
            Ok(_) => LlmState::Off("llm.yaml: enabled is false".into()),
            Err(err) => {
                tracing::error!(%err, "llm_config_invalid: the LLM is off until llm.yaml is fixed");
                LlmState::Off(format!("llm_config_invalid: {err}"))
            }
        }
    }

    pub fn understand_version(&self) -> String {
        format!("understand/{}", self.understand.prompt)
    }

    /// Whether the understand prompt lists the categories from config/categories.yaml
    /// (it has [`CATEGORY_LIST`]; `understand/5` on): it then gets the groups' answer
    /// schema and each item's ad-signal hint. Older prompts name the 8 news categories
    /// themselves, by their bare ids.
    pub fn lists_categories(&self) -> bool {
        self.understand_prompt.contains(CATEGORY_LIST)
    }

    /// An optional task's settings, prompt and prompt version (`<task>/<prompt>`), when
    /// llm.yaml has it.
    pub fn optional_task(&self, name: &str) -> Option<(&TaskSettings, &str, String)> {
        self.optional
            .get(name)
            .map(|(task, prompt)| (task, prompt.as_str(), format!("{name}/{}", task.prompt)))
    }

    /// The call's cost from the configured prices (the model asked, if the answering one
    /// has no price of its own).
    pub fn cost(&self, model: &str, usage: &Usage) -> f64 {
        let prices = self
            .prices
            .get(model)
            .or_else(|| self.prices.get(&self.understand.model))
            .copied()
            .unwrap_or(Prices {
                input: 0.0,
                output: 0.0,
                cache_read: 0.0,
                cache_write: 0.0,
            });
        (usage.input as f64 * prices.input
            + usage.output as f64 * prices.output
            + usage.cache_read as f64 * prices.cache_read
            + usage.cache_write as f64 * prices.cache_write)
            / 1_000_000.0
    }
}

/// `config/llm.yaml` while the pipeline runs: checked every [`crate::reload::CHECK_EVERY`],
/// so a file written, fixed, removed or switched off after startup (or a prompt edited)
/// takes effect within a minute. Unlike other settings files, an invalid one does not keep
/// the last valid settings: it switches the LLM off, so no call is made on settings nobody
/// meant. The file and the prompt are read outside the lock.
pub struct LlmConfig {
    path: PathBuf,
    loaded: std::sync::Mutex<Checked>,
}

struct Checked {
    /// None: there is no llm.yaml.
    state: Option<std::sync::Arc<LlmState>>,
    checked_at: chrono::DateTime<chrono::Utc>,
}

impl LlmConfig {
    /// Nothing is read until the first [`LlmConfig::get`].
    pub fn new(path: &Path) -> LlmConfig {
        LlmConfig {
            path: path.to_path_buf(),
            loaded: std::sync::Mutex::new(Checked {
                state: None,
                checked_at: chrono::DateTime::<chrono::Utc>::MIN_UTC,
            }),
        }
    }

    /// The settings in force (None without llm.yaml), after a check of the file if one is due.
    pub fn get(&self, now: chrono::DateTime<chrono::Utc>) -> Option<std::sync::Arc<LlmState>> {
        let previous = {
            let mut loaded = self.lock();
            if now - loaded.checked_at < crate::reload::CHECK_EVERY {
                return loaded.state.clone();
            }
            loaded.checked_at = now;
            loaded.state.clone()
        };
        let fresh = match std::fs::read(&self.path) {
            Ok(bytes) => Some(std::sync::Arc::new(LlmSettings::state(&self.path, bytes))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                tracing::error!(path = %self.path.display(), %err, "cannot read the LLM settings: the LLM is off");
                Some(std::sync::Arc::new(LlmState::Off(format!(
                    "cannot read llm.yaml: {err}"
                ))))
            }
        };
        let key = |state: &Option<std::sync::Arc<LlmState>>| match state.as_deref() {
            None => "missing".to_string(),
            Some(LlmState::On(settings)) => format!("on {}", settings.hash),
            Some(LlmState::Off(why)) => format!("off {why}"),
        };
        if key(&previous) != key(&fresh) {
            match fresh.as_deref() {
                None => {
                    tracing::info!(path = %self.path.display(), "no LLM settings: items no rule decides go to a person")
                }
                Some(LlmState::On(settings)) => {
                    tracing::info!(path = %self.path.display(), hash = %settings.hash, "LLM settings loaded: the LLM is on")
                }
                Some(LlmState::Off(why)) => {
                    tracing::warn!(path = %self.path.display(), %why, "the LLM is off")
                }
            }
        }
        // Workers checking at the same time read the same file: the last one to finish wins,
        // and any of them is as fresh as a check can be.
        self.lock().state = fresh.clone();
        fresh
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Checked> {
        // Plain data that every write leaves whole: a panic elsewhere can't half-update it.
        self.loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// An understand prompt numbered 5 or above answers with the groups, so it must list the
/// categories ([`CATEGORY_LIST`]): without it, it would get the old schema of bare news ids.
fn check_understand_prompt(version: &str, prompt: &str) -> Result<(), String> {
    match version.parse::<u32>() {
        Ok(number) if number >= 5 && !prompt.contains(CATEGORY_LIST) => Err(format!(
            "prompts/understand/{version}.md must list the categories with {CATEGORY_LIST}"
        )),
        _ => Ok(()),
    }
}

/// A prompt version is a plain name: no path separators, no `..`.
fn is_version_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(['/', '\\']) && !name.contains("..")
}

/// `prompts/<task>/<version>.md` next to llm.yaml.
fn read_prompt(llm_yaml: &Path, task: &str, version: &str) -> Result<String, LlmConfigError> {
    let path = llm_yaml
        .parent()
        .unwrap_or(Path::new("."))
        .join("prompts")
        .join(task)
        .join(format!("{version}.md"));
    std::fs::read_to_string(&path).map_err(|source| LlmConfigError::Prompt { path, source })
}

/// Token counts of a response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
}

impl Usage {
    pub fn of(response: &serde_json::Value) -> Usage {
        let n = |key: &str| response["usage"][key].as_i64().unwrap_or(0);
        Usage {
            input: n("input_tokens"),
            output: n("output_tokens"),
            cache_read: n("cache_read_input_tokens"),
            cache_write: n("cache_creation_input_tokens"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// No key, a rejected key, or no permission: nothing will work until an operator acts.
    #[error("the API refused the key: {0}")]
    Unavailable(String),
    /// The request itself was wrong (a bad model id, a bad parameter): a configuration problem.
    #[error("the API rejected the request: {0}")]
    Rejected(String),
    /// Rate limits, overload, network trouble, after the retries: try again later.
    #[error("the API is not answering now: {0}")]
    Transient(String),
}

/// A successful response: its JSON body and request id.
#[derive(Debug, Clone)]
pub struct Response {
    pub body: serde_json::Value,
    pub request_id: Option<String>,
}

pub struct ClaudeClient {
    http: reqwest::Client,
}

impl ClaudeClient {
    pub fn new() -> Result<ClaudeClient, reqwest::Error> {
        Ok(ClaudeClient {
            http: reqwest::Client::builder().build()?,
        })
    }

    /// POST /v1/messages, with the retries the settings allow.
    pub async fn messages(
        &self,
        settings: &LlmSettings,
        body: &serde_json::Value,
    ) -> Result<Response, CallError> {
        let (text, request_id) = self
            .send(
                settings,
                reqwest::Method::POST,
                "/v1/messages",
                Some(body),
                settings.refusal_fallback,
                Duration::from_secs(settings.request.timeout_seconds),
            )
            .await?;
        let body = serde_json::from_str(&text)
            .map_err(|e| CallError::Transient(format!("the response is not JSON: {e}")))?;
        Ok(Response { body, request_id })
    }

    /// POST /v1/messages/batches: `requests` as (custom_id, Messages request). Batches take
    /// no refusal fallback: the requests must not carry it, and no beta header is sent.
    pub async fn create_batch(
        &self,
        settings: &LlmSettings,
        requests: &[(String, serde_json::Value)],
    ) -> Result<Batch, CallError> {
        let body = serde_json::json!({
            "requests": requests.iter().map(|(id, params)| serde_json::json!({"custom_id": id, "params": params}))
                .collect::<Vec<_>>()
        });
        let (text, _) = self
            .send(
                settings,
                reqwest::Method::POST,
                "/v1/messages/batches",
                Some(&body),
                false,
                BATCH_TIMEOUT.max(Duration::from_secs(settings.request.timeout_seconds)),
            )
            .await?;
        Batch::read(&text)
    }

    /// GET /v1/messages/batches/{id}.
    pub async fn batch(&self, settings: &LlmSettings, id: &str) -> Result<Batch, CallError> {
        let (text, _) = self
            .send(
                settings,
                reqwest::Method::GET,
                &format!("/v1/messages/batches/{id}"),
                None,
                false,
                Duration::from_secs(settings.request.timeout_seconds),
            )
            .await?;
        Batch::read(&text)
    }

    /// GET /v1/messages/batches/{id}/results: one result per line, in any order. Read from
    /// the configured API URL (not a URL the response names: the key goes nowhere else).
    pub async fn batch_results(
        &self,
        settings: &LlmSettings,
        id: &str,
    ) -> Result<Vec<BatchResult>, CallError> {
        let (text, _) = self
            .send(
                settings,
                reqwest::Method::GET,
                &format!("/v1/messages/batches/{id}/results"),
                None,
                false,
                BATCH_TIMEOUT.max(Duration::from_secs(settings.request.timeout_seconds)),
            )
            .await?;
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str::<BatchResult>(line)
                    .map_err(|e| CallError::Transient(format!("a batch result line is unreadable: {e}")))
            })
            .collect()
    }

    /// One request to the API, with the retries the settings allow: the 200 response's
    /// text and request id.
    async fn send(
        &self,
        settings: &LlmSettings,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
        fallback_beta: bool,
        timeout: Duration,
    ) -> Result<(String, Option<String>), CallError> {
        let key = std::env::var(&settings.api_key_env).unwrap_or_default();
        if key.trim().is_empty() {
            return Err(CallError::Unavailable(format!(
                "no API key in ${}",
                settings.api_key_env
            )));
        }
        let url = format!("{}{path}", settings.api_url);
        let mut last = String::new();
        for attempt in 0..=settings.request.retries {
            let mut request = self
                .http
                .request(method.clone(), &url)
                .timeout(timeout)
                .header("x-api-key", key.trim())
                .header("anthropic-version", API_VERSION);
            if let Some(body) = body {
                request = request.header("content-type", "application/json").json(body);
            }
            if fallback_beta {
                request = request.header("anthropic-beta", FALLBACK_BETA);
            }
            let wait = match request.send().await {
                Err(err) => {
                    last = format!("request failed: {err}");
                    backoff(attempt)
                }
                Ok(response) => {
                    let status = response.status().as_u16();
                    let request_id = response
                        .headers()
                        .get("request-id")
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    let retry_after = response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(|s| Duration::from_secs(s).min(MAX_RETRY_AFTER));
                    let text = response
                        .text()
                        .await
                        .map_err(|e| CallError::Transient(format!("reading the response: {e}")))?;
                    match status {
                        200 => return Ok((text, request_id)),
                        401 | 403 => {
                            return Err(CallError::Unavailable(format!(
                                "HTTP {status}: {}",
                                error_message(&text)
                            )));
                        }
                        408 | 409 | 429 | 500..=599 => {
                            last = format!("HTTP {status}: {}", error_message(&text));
                            retry_after.unwrap_or_else(|| backoff(attempt))
                        }
                        _ => {
                            return Err(CallError::Rejected(format!(
                                "HTTP {status}: {}",
                                error_message(&text)
                            )));
                        }
                    }
                }
            };
            if attempt < settings.request.retries {
                tracing::warn!(attempt, error = %last, ?wait, "Claude API call failed; retrying");
                tokio::time::sleep(wait).await;
            }
        }
        Err(CallError::Transient(last))
    }
}

/// A message batch as the API describes it (the fields the pipeline reads).
#[derive(Debug, Clone, Deserialize)]
pub struct Batch {
    /// The API's batch id (`msgbatch_…`).
    pub id: String,
    /// in_progress | canceling | ended
    pub processing_status: String,
}

impl Batch {
    fn read(text: &str) -> Result<Batch, CallError> {
        serde_json::from_str(text).map_err(|e| CallError::Transient(format!("the batch is unreadable: {e}")))
    }
}

/// One line of a batch's results.
#[derive(Debug, Clone, Deserialize)]
pub struct BatchResult {
    /// The id the request was sent with.
    pub custom_id: String,
    /// `{"type": "succeeded", "message": …}`, or errored, canceled or expired.
    pub result: serde_json::Value,
}

/// The question a Messages request asks, as a hash: the request without the refusal
/// fallback (batches don't take it), so a batch answer is found for the same question
/// the stage would ask live.
pub fn question_hash(body: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(batch_request(body).to_string().as_bytes()))
}

/// A Messages request as a batch takes it: without the refusal fallback.
pub fn batch_request(body: &serde_json::Value) -> serde_json::Value {
    let mut request = body.clone();
    if let Some(object) = request.as_object_mut() {
        object.remove("fallbacks");
    }
    request
}

/// 1 s, 2 s, 4 s … up to a minute.
fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.min(6)).min(MAX_RETRY_AFTER)
}

/// The API's error message, or the start of the body.
fn error_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(String::from))
        .unwrap_or_else(|| body.chars().take(200).collect())
}

/// What the LLM is told about an item. Masked on the way out.
#[derive(Debug, Clone)]
pub struct ItemForLlm<'a> {
    pub source_id: &'a str,
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The normalizer's display text (the title is already its first line).
    pub text: &'a str,
    /// The quality gate's ad signals for the item, a hint for prompts that list the
    /// categories ([`LlmSettings::lists_categories`]); empty for older prompts.
    pub ad_signals: &'a [String],
}

/// What the understand task sends about an item: its `<item>` block and its `<context>`
/// block, masked with one set of contact tokens, and the token map (token → real value)
/// the masking made. Deterministic: built again from the same item and contexts, it gives
/// the same text and the same tokens, which is how an answer's tokens are read back.
#[derive(Debug, Clone)]
pub struct Masked {
    pub text: String,
    /// The item's own text, masked (what a reviewer is shown).
    pub item_text: String,
    pub tokens: crate::normalize::TokenMap,
}

/// The item block and its context block, masked together: a phone or email in a comment
/// gets the token it has in the item. `contexts` in inbox order (as the stage loads them).
///
/// Tokens are numbered over the item first, then each context's whole text in that order,
/// before comments are sorted by reactions and anything is cut to the budget: a context
/// added later (a higher inbox id) only adds higher numbers, and new reactions renumber
/// nothing. (A context whose own text changes can still shift the numbers after it.)
pub fn understand_block(item: &ItemForLlm<'_>, contexts: &[ContextForLlm]) -> Masked {
    let mut masker = crate::normalize::Masker::default();
    let item_text = masker.mask(item.text);
    let masked: Vec<ContextForLlm> = contexts
        .iter()
        .map(|c| ContextForLlm {
            kind: c.kind.clone(),
            text: masker.mask(&c.text),
            reactions: c.reactions,
        })
        .collect();
    let text = item_block(item, &item_text) + &context_block(&masked);
    Masked {
        text,
        item_text,
        tokens: masker.into_tokens(),
    }
}

/// The `<item>` block: the item's content as data. The text can't open or close an
/// `<item>` tag of its own (`<item` and `</item` in it, any case or spacing, get a `_`).
/// `masked_text` is the item's text, masked.
fn item_block(item: &ItemForLlm<'_>, masked_text: &str) -> String {
    let published = item
        .published_at
        .map(|t| t.to_rfc3339())
        .unwrap_or_else(|| "unknown".into());
    // The gate's signal names: ours, not the item's words.
    let hint = if item.ad_signals.is_empty() {
        String::new()
    } else {
        format!("ad signals: {}\n", item.ad_signals.join(", "))
    };
    format!(
        "<item>\nsource: {}\npublished: {published}\n{hint}text:\n{}\n</item>",
        escape_tags(item.source_id),
        escape_tags(masked_text)
    )
}

/// A context of the item (docs/specs/context-requests.md): what it is (`comment`,
/// `article`, `post`), its text and reactions.
#[derive(Debug, Clone)]
pub struct ContextForLlm {
    pub kind: String,
    pub text: String,
    pub reactions: Option<i64>,
}

/// Limits on the context shown: comments, characters per article or post, characters in all.
const CONTEXT_COMMENTS: usize = 20;
const CONTEXT_PIECE_CHARS: usize = 4000;
const CONTEXT_CHARS: usize = 8000;

/// The `<context>` block after the item: comments (most reacted first) and linked pages,
/// already masked (with the item's tokens), cut to the budget (never inside a token) and
/// escaped, labelled by what they are; empty without contexts.
fn context_block(contexts: &[ContextForLlm]) -> String {
    if contexts.is_empty() {
        return String::new();
    }
    let mut comments: Vec<&ContextForLlm> = contexts.iter().filter(|c| c.kind == "comment").collect();
    comments.sort_by(|a, b| b.reactions.unwrap_or(0).cmp(&a.reactions.unwrap_or(0)));
    let pages = contexts.iter().filter(|c| c.kind != "comment");
    let mut out = String::from("\n<context>\n");
    let mut used = 0usize;
    let clean =
        |text: &str, limit: usize| -> String { escape_tags(crate::normalize::truncate_masked(text, limit)) };
    for page in pages {
        if used >= CONTEXT_CHARS {
            break;
        }
        let label = if page.kind == "article" {
            "linked article"
        } else {
            "linked post"
        };
        let text = clean(
            &page.text,
            CONTEXT_PIECE_CHARS.min(CONTEXT_CHARS.saturating_sub(used)),
        );
        used += text.chars().count();
        out.push_str(&format!("[{label}]\n{text}\n"));
    }
    for comment in comments.into_iter().take(CONTEXT_COMMENTS) {
        if used >= CONTEXT_CHARS {
            break;
        }
        let text = clean(&comment.text, CONTEXT_CHARS - used);
        used += text.chars().count();
        out.push_str(&format!(
            "[comment, unverified, {} reactions] {text}\n",
            comment.reactions.unwrap_or(0)
        ));
    }
    out.push_str("</context>");
    out
}

/// The tags that delimit data in our requests.
const DATA_TAGS: [&str; 4] = ["item", "mention", "candidates", "context"];

/// Data can't open or close one of our data tags: `<item…` / `</item…` (and `mention`,
/// `candidates`; whitespace allowed around the `/`, any case) become `<_item…` / `<_/item…`.
pub fn escape_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        out.push(c);
        if c == '<' {
            let rest = text[i + 1..].trim_start();
            let rest = rest.strip_prefix('/').map(str::trim_start).unwrap_or(rest);
            let starts_tag = DATA_TAGS.iter().any(|tag| {
                rest.get(..tag.len())
                    .is_some_and(|word| word.eq_ignore_ascii_case(tag))
            });
            if starts_tag {
                out.push('_');
            }
        }
    }
    out
}

/// Where a prompt lists the categories (`understand/5` on): replaced by one line per
/// category of config/categories.yaml, in the file's order.
pub const CATEGORY_LIST: &str = "{{categories}}";

/// The understand prompt as sent: with [`CATEGORY_LIST`] replaced by the list in force,
/// `  - <id> (<English label>): <definition>` (a list inside the prompt's `category`
/// item). The same bytes for every item while the list
/// and the prompt don't change, so it stays the cached prefix.
pub fn understand_system(settings: &LlmSettings, categories: &crate::categories::Categories) -> String {
    if !settings.lists_categories() {
        return settings.understand_prompt.clone();
    }
    let list = categories
        .all()
        .iter()
        .map(|c| {
            if c.definition.is_empty() {
                format!("  - {} ({})", c.id, c.label_en)
            } else {
                format!("  - {} ({}): {}", c.id, c.label_en, c.definition)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    settings.understand_prompt.replace(CATEGORY_LIST, &list)
}

/// The understand answer's JSON schema (structured output). A prompt that lists the
/// categories (`understand/5` on) gets the groups' answer: group, a category of the list in
/// force, proposed_category and people. Older prompts name the news categories by their
/// bare ids (`traffic`), which the answer's check reads as `news/traffic`.
pub fn understand_schema(listed: Option<&crate::categories::Categories>) -> serde_json::Value {
    let mention = serde_json::json!({
        "type": "object",
        "properties": {
            "place": {"type": "string"},
            "role": {"type": "string", "enum": ROLES},
            "district": {"type": "string"}
        },
        "required": ["place", "role", "district"],
        "additionalProperties": false
    });
    let Some(categories) = listed else {
        return serde_json::json!({
            "type": "object",
            "properties": {
                "category": {"type": "string", "enum": crate::categories::LEGACY_IDS},
                "summary": {"type": "string"},
                "mentions": {"type": "array", "items": mention},
                "status": {"type": "string", "enum": STATUSES},
                "needs_location": {"type": "boolean"},
                "confidence": {"type": "number"}
            },
            "required": ["category", "summary", "mentions", "status", "needs_location", "confidence"],
            "additionalProperties": false
        });
    };
    let groups: Vec<&str> = crate::categories::Group::ALL.iter().map(|g| g.id()).collect();
    let ids: Vec<&str> = categories.all().iter().map(|c| c.id.as_str()).collect();
    serde_json::json!({
        "type": "object",
        "properties": {
            "group": {"type": "string", "enum": groups},
            "category": {"type": "string", "enum": ids},
            "proposed_category": {"anyOf": [
                {"type": "null"},
                {
                    "type": "object",
                    "properties": {
                        "slug": {"type": "string"},
                        "label_vi": {"type": "string"},
                        "label_en": {"type": "string"}
                    },
                    "required": ["slug", "label_vi", "label_en"],
                    "additionalProperties": false
                }
            ]},
            "summary": {"type": "string"},
            "mentions": {"type": "array", "items": mention},
            "status": {"type": "string", "enum": STATUSES},
            "needs_location": {"type": "boolean"},
            "people": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "role": {"type": "string", "enum": crate::people::ROLES},
                    "contacts": {"type": "array", "items": {
                        "type": "object",
                        "properties": {
                            "kind": {"type": "string", "enum": crate::people::KINDS},
                            "value": {"type": "string"}
                        },
                        "required": ["kind", "value"],
                        "additionalProperties": false
                    }}
                },
                "required": ["name", "role", "contacts"],
                "additionalProperties": false
            }},
            "confidence": {"type": "number"}
        },
        "required": ["group", "category", "proposed_category", "summary", "mentions", "status",
                     "needs_location", "people", "confidence"],
        "additionalProperties": false
    })
}

/// The Messages request for one item. The system block (the prompt, with the category list
/// when it lists them) is the same bytes for every item, marked for caching; `retry` adds
/// the previous answer and what was wrong.
pub fn understand_request(
    settings: &LlmSettings,
    categories: &crate::categories::Categories,
    item: &str,
    retry: Option<(&str, &str)>,
) -> serde_json::Value {
    let listed = settings.lists_categories().then_some(categories);
    task_request(
        settings,
        &settings.understand,
        &understand_system(settings, categories),
        understand_schema(listed),
        item,
        retry,
    )
}

/// The Messages request for a task: its prompt as the cached system block, `user` (the
/// data) as the message, the task's JSON schema as the output format.
pub fn task_request(
    settings: &LlmSettings,
    task: &TaskSettings,
    prompt: &str,
    schema: serde_json::Value,
    user: &str,
    retry: Option<(&str, &str)>,
) -> serde_json::Value {
    let mut messages = vec![serde_json::json!({"role": "user", "content": user})];
    if let Some((previous, problem)) = retry {
        messages.push(serde_json::json!({"role": "assistant", "content": previous}));
        messages.push(serde_json::json!({"role": "user", "content": format!(
            "That answer can't be used: {problem}. Answer again for the same item, following the instructions."
        )}));
    }
    let mut body = serde_json::json!({
        "model": task.model,
        "max_tokens": task.max_tokens,
        "system": [{"type": "text", "text": prompt, "cache_control": {"type": "ephemeral"}}],
        "messages": messages,
        "output_config": {
            "effort": task.effort,
            "format": {"type": "json_schema", "schema": schema}
        }
    });
    if settings.refusal_fallback {
        body["fallbacks"] = serde_json::json!("default");
    }
    body
}

/// What a response says.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply<T = Understanding> {
    /// A usable answer and the confidence the model gave it.
    Answer(T, f64),
    /// The model declined (stop_reason refusal).
    Refused,
    /// Not usable: the text, and what is wrong with it.
    Invalid(String, String),
}

/// Reads and checks a response: stop reason first, then the text as the answer, then the
/// checks every answer goes through (the output format, a confidence from 0 to 1, and
/// mentions of places the item really names). `item_texts` are the item's texts a place
/// may be written as (as written, and with abbreviations expanded), folded.
pub fn parse_understanding(response: &serde_json::Value, item_texts: &[&str]) -> Reply {
    let (text, fields, confidence) = match read_answer(response) {
        Ok(read) => read,
        Err(reply) => return reply,
    };
    let answer = match Understanding::from_answer(&fields) {
        Ok(answer) => answer,
        Err(err) => return Reply::Invalid(text, err.to_string()),
    };
    let named = |place: &str| item_texts.iter().any(|text| names_in(place, text));
    if let Some(Mention { place, .. }) = answer.mentions.iter().find(|m| !named(&m.place)) {
        return Reply::Invalid(text, format!("the item does not name the place {place:?}"));
    }
    Reply::Answer(answer, confidence)
}

/// What every task's response goes through: the stop reason, the text as JSON, and a
/// confidence from 0 to 1. Ok: the text, the answer's other fields, the confidence.
pub fn read_answer<T>(response: &serde_json::Value) -> Result<(String, serde_json::Value, f64), Reply<T>> {
    let stop = response["stop_reason"].as_str().unwrap_or("");
    if stop == "refusal" {
        return Err(Reply::Refused);
    }
    let text: String = response["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    if stop == "max_tokens" {
        return Err(Reply::Invalid(
            text,
            "the answer was cut off at max_tokens".into(),
        ));
    }
    let value: serde_json::Value = match serde_json::from_str(text.trim()) {
        Ok(value) => value,
        Err(err) => return Err(Reply::Invalid(text, format!("not JSON: {err}"))),
    };
    let Some(confidence) = value["confidence"].as_f64().filter(|c| (0.0..=1.0).contains(c)) else {
        return Err(Reply::Invalid(
            text,
            "confidence must be a number from 0 to 1".into(),
        ));
    };
    let mut fields = value;
    if let Some(object) = fields.as_object_mut() {
        object.remove("confidence");
    }
    Ok((text, fields, confidence))
}

/// Every word of the place appears among the item's words (accents and case aside).
fn names_in(place: &str, item_folded: &str) -> bool {
    let words: std::collections::BTreeSet<String> = item_folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
    let folded = fold(place);
    let place_words: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    !place_words.is_empty() && place_words.iter().all(|w| words.contains(*w))
}

/// One API call as `pipeline.llm_calls` records it.
#[derive(Debug, Clone, Copy)]
pub struct CallRecord<'a> {
    /// `understand`, or `understand-eval` for `llm eval`.
    pub task: &'a str,
    /// The item, if the call was about one in the pipeline.
    pub raw_item_id: Option<i64>,
    pub settings: &'a LlmSettings,
    /// The model asked and the prompt version (`understand/2`).
    pub model: &'a str,
    pub prompt_version: &'a str,
    pub response: Option<&'a Response>,
    pub latency_ms: i64,
    /// ok | unsure | invalid | refused | error
    pub outcome: &'a str,
    pub error: Option<&'a str>,
    pub called_at: chrono::DateTime<chrono::Utc>,
    /// Answered in this batch, at this share of the price (`batch.price_share`).
    pub batch: Option<(&'a str, f64)>,
}

impl LlmSettings {
    /// A response's cost: the answering model's prices (the model asked, if that one has
    /// none of its own).
    pub fn cost_of(&self, response: &Response) -> f64 {
        self.cost_for(&self.understand.model, response)
    }

    /// The same, for a call that asked `asked`.
    pub fn cost_for(&self, asked: &str, response: &Response) -> f64 {
        let answered = response.body["model"].as_str().unwrap_or(asked);
        let priced = if self.prices.contains_key(answered) {
            answered
        } else {
            asked
        };
        self.cost(priced, &Usage::of(&response.body))
    }
}

/// Writes the call's row, on its own (not in a stage's transaction): the money is spent
/// whatever happens next.
pub async fn record_call(db: impl sqlx::PgExecutor<'_>, call: &CallRecord<'_>) -> Result<(), sqlx::Error> {
    let usage = call.response.map(|r| Usage::of(&r.body)).unwrap_or_default();
    // Counts past i32 are not real token counts or latencies: saturate rather than fail.
    let small = |n: i64| i32::try_from(n).unwrap_or(i32::MAX);
    sqlx::query(
        "INSERT INTO pipeline.llm_calls (task, raw_item_id, model, answered_by, prompt_version, settings_hash,
             input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, latency_ms,
             stop_reason, outcome, request_id, error, called_at, batch_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)",
    )
    .bind(call.task)
    .bind(call.raw_item_id)
    .bind(call.model)
    .bind(call.response.and_then(|r| r.body["model"].as_str()))
    .bind(call.prompt_version)
    .bind(&call.settings.hash)
    .bind(small(usage.input))
    .bind(small(usage.output))
    .bind(small(usage.cache_read))
    .bind(small(usage.cache_write))
    .bind(
        call.response
            .map(|r| call.settings.cost_for(call.model, r) * call.batch.map_or(1.0, |(_, share)| share))
            .unwrap_or(0.0),
    )
    .bind(small(call.latency_ms))
    .bind(call.response.and_then(|r| r.body["stop_reason"].as_str()))
    .bind(call.outcome)
    .bind(call.response.and_then(|r| r.request_id.as_deref()))
    .bind(call.error)
    .bind(call.called_at)
    .bind(call.batch.map(|(id, _)| id))
    .execute(db)
    .await?;
    Ok(())
}

/// The start of the Ho Chi Minh City day (UTC+7, no daylight saving) of `now`: daily caps
/// count from it.
pub fn day_start(now: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::Utc> {
    let offset = chrono::Duration::hours(7);
    ((now + offset).date_naive().and_time(chrono::NaiveTime::MIN) - offset).and_utc()
}

/// What every LLM call (the stage's and `llm eval`'s) has cost so far on the Ho Chi Minh
/// City day of `now` (UTC+7, no daylight saving): what the daily spend cap is checked on.
pub async fn spent_today(
    pool: &sqlx::PgPool,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<f64, sqlx::Error> {
    // With the estimates of the day's batches not collected yet: their calls are recorded
    // on the day they were sent.
    sqlx::query_scalar(
        "SELECT coalesce((SELECT sum(cost_usd) FROM pipeline.llm_calls WHERE called_at >= $1), 0)
              + coalesce((SELECT sum(estimate_usd) FROM pipeline.llm_batches
                           WHERE state = 'submitted' AND submitted_at >= $1), 0)",
    )
    .bind(day_start(now))
    .fetch_one(pool)
    .await
}

/// One question to the LLM for a task (the call, its records and one retry of an invalid
/// answer).
pub struct Question<'a> {
    /// The task recorded on each call (`pick_candidate`).
    pub record_task: &'a str,
    pub raw_item_id: Option<i64>,
    pub task: &'a TaskSettings,
    pub prompt: &'a str,
    /// `pick_candidate/1`
    pub prompt_version: &'a str,
    pub schema: serde_json::Value,
    /// The data, already masked and escaped.
    pub user: &'a str,
    pub now: chrono::DateTime<chrono::Utc>,
}

/// What the LLM made of a question.
#[derive(Debug)]
pub enum Asked<T> {
    /// An answer at or above the task's confidence threshold, and who gave it
    /// (`llm:<model>@<prompt version>`).
    Sure {
        answer: T,
        confidence: f64,
        by: String,
    },
    /// An answer below the threshold: for a person, as a suggestion.
    Unsure {
        answer: T,
        confidence: f64,
    },
    Refused,
    /// Invalid twice: what was wrong the second time.
    Invalid(String),
    /// The call failed (after the client's retries).
    Failed(CallError),
}

/// Asks, records every call in `pipeline.llm_calls` (on the pool: outside any stage
/// transaction), and retries an invalid answer once with what was wrong.
pub async fn ask<T>(
    pool: &sqlx::PgPool,
    client: &ClaudeClient,
    settings: &LlmSettings,
    question: &Question<'_>,
    parse: impl Fn(&serde_json::Value) -> Reply<T>,
) -> Result<Asked<T>, sqlx::Error> {
    let mut retry: Option<(String, String)> = None;
    loop {
        let body = task_request(
            settings,
            question.task,
            question.prompt,
            question.schema.clone(),
            question.user,
            retry.as_ref().map(|(t, p)| (t.as_str(), p.as_str())),
        );
        let started = std::time::Instant::now();
        let result = client.messages(settings, &body).await;
        let latency_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let record = |response, outcome, error| AskCall {
            pool,
            settings,
            question,
            response,
            latency_ms,
            outcome,
            error,
        };
        let response = match result {
            Ok(response) => response,
            Err(err) => {
                record(None, "error", Some(err.to_string())).write().await?;
                return Ok(Asked::Failed(err));
            }
        };
        match parse(&response.body) {
            Reply::Answer(answer, confidence) => {
                if confidence >= question.task.confidence_threshold {
                    record(Some(&response), "ok", None).write().await?;
                    let model = response.body["model"].as_str().unwrap_or(&question.task.model);
                    let by = format!("llm:{model}@{}", question.prompt_version);
                    return Ok(Asked::Sure {
                        answer,
                        confidence,
                        by,
                    });
                }
                record(Some(&response), "unsure", None).write().await?;
                return Ok(Asked::Unsure { answer, confidence });
            }
            Reply::Refused => {
                record(Some(&response), "refused", None).write().await?;
                return Ok(Asked::Refused);
            }
            Reply::Invalid(text, problem) => {
                record(Some(&response), "invalid", Some(problem.clone()))
                    .write()
                    .await?;
                if retry.is_some() {
                    return Ok(Asked::Invalid(problem));
                }
                retry = Some((text, problem));
            }
        }
    }
}

/// A call of [`ask`], to record.
struct AskCall<'a> {
    pool: &'a sqlx::PgPool,
    settings: &'a LlmSettings,
    question: &'a Question<'a>,
    response: Option<&'a Response>,
    latency_ms: i64,
    outcome: &'static str,
    error: Option<String>,
}

impl AskCall<'_> {
    async fn write(self) -> Result<(), sqlx::Error> {
        let call = CallRecord {
            task: self.question.record_task,
            raw_item_id: self.question.raw_item_id,
            settings: self.settings,
            model: &self.question.task.model,
            prompt_version: self.question.prompt_version,
            response: self.response,
            latency_ms: self.latency_ms,
            outcome: self.outcome,
            error: self.error.as_deref(),
            called_at: self.question.now,
            batch: None,
        };
        record_call(self.pool, &call).await
    }
}
