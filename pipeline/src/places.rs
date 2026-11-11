//! Places (pipeline spec, "Place resolver"; pipeline-rust spec, "Places client"): the
//! Places API (New) Text Search, restricted to the city's bounds, its answers cached by
//! query, and the prototype's name matching (git history `d2c4ae5:observe/geocode.py`).
//!
//! - [`PlacesSettings`]: `config/places.yaml`. Credentials come from the environment
//!   variables it names: a service-account key file (OAuth tokens from a signed JWT,
//!   refreshed before they expire) or an API key. With neither, Places is off.
//! - [`PlacesClient::search`]: one Text Search, with retries of 408/429/5xx.
//! - [`lookup`]: a search through `pipeline.places_cache` (empty answers expire).
//! - [`match_candidates`]: which candidates name the mentioned place.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::config::{ConfigFileError, decode_yaml, settings_hash};
use crate::normalize::fold;

/// The response fields asked for (the field mask is billed by what it names).
pub const FIELD_MASK: &str =
    "places.id,places.displayName,places.formattedAddress,places.location,places.types";
pub const SEARCH_PATH: &str = "/v1/places:searchText";
const OAUTH_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LatLng {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub low: LatLng,
    pub high: LatLng,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequestSettings {
    pub timeout_seconds: u64,
    pub retries: u32,
    pub language: String,
    pub region: String,
    pub page_size: u32,
    pub city_suffix: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AreaRadius {
    pub ward: u32,
    pub district: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    version: u32,
    api_url: String,
    service_account_file_env: String,
    api_key_env: String,
    request: RequestSettings,
    bounds: Bounds,
    same_place_within_m: f64,
    area_radius_m: AreaRadius,
    miss_ttl_hours: u32,
}

/// Area circle radii in metres, checked to be from 1 to 100 km.
#[derive(Debug, Clone, Copy)]
pub struct AreaRadii {
    pub ward: i32,
    pub district: i32,
}

#[derive(Debug, Clone)]
pub struct PlacesSettings {
    pub api_url: String,
    pub service_account_file_env: String,
    pub api_key_env: String,
    pub request: RequestSettings,
    pub bounds: Bounds,
    pub same_place_within_m: f64,
    pub area_radius_m: AreaRadii,
    pub miss_ttl: chrono::Duration,
    /// Hash of the settings, part of the resolve stage's version.
    pub hash: String,
}

#[derive(Debug, thiserror::Error)]
pub enum PlacesConfigError {
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

impl PlacesSettings {
    pub fn from_file(path: &Path) -> Result<PlacesSettings, PlacesConfigError> {
        let bytes = std::fs::read(path).map_err(|source| PlacesConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let file: SettingsFile = decode_yaml(path, bytes)?;
        let invalid = |problem: &str| PlacesConfigError::Invalid {
            path: path.to_path_buf(),
            problem: problem.to_string(),
        };
        if file.version != 1 {
            return Err(invalid("version must be 1"));
        }
        if file.api_url.trim().is_empty() {
            return Err(invalid("api_url must be set"));
        }
        if file.request.timeout_seconds == 0 || file.request.page_size == 0 {
            return Err(invalid(
                "request.timeout_seconds and request.page_size must be at least 1",
            ));
        }
        let b = &file.bounds;
        if !(b.low.latitude < b.high.latitude && b.low.longitude < b.high.longitude) {
            return Err(invalid("bounds.low must be south-west of bounds.high"));
        }
        if file.same_place_within_m.is_nan() || file.same_place_within_m < 0.0 {
            return Err(invalid("same_place_within_m must be 0 or more"));
        }
        let radius = |m: u32| i32::try_from(m).ok().filter(|m| (1..=100_000).contains(m));
        let (Some(ward), Some(district)) = (
            radius(file.area_radius_m.ward),
            radius(file.area_radius_m.district),
        ) else {
            return Err(invalid("area_radius_m values must be from 1 to 100000"));
        };
        let hash = settings_hash(path, &file, &[])?;
        Ok(PlacesSettings {
            api_url: file.api_url.trim_end_matches('/').to_string(),
            service_account_file_env: file.service_account_file_env,
            api_key_env: file.api_key_env,
            request: file.request,
            bounds: file.bounds,
            same_place_within_m: file.same_place_within_m,
            area_radius_m: AreaRadii { ward, district },
            miss_ttl: chrono::Duration::hours(i64::from(file.miss_ttl_hours)),
            hash,
        })
    }

    /// The query for a mention: the place, the district the item gives, the city.
    pub fn query(&self, place: &str, district: &str) -> String {
        let mut parts = vec![place.trim()];
        let district = district.trim();
        if !district.is_empty() && !fold(place).contains(&fold(district)) {
            parts.push(district);
        }
        parts.push(self.request.city_suffix.as_str());
        parts.join(", ")
    }

    /// The Text Search body for a query, as recorded in the corpus's places recordings.
    pub fn request_body(&self, query: &str) -> serde_json::Value {
        serde_json::json!({
            "textQuery": query,
            "languageCode": self.request.language,
            "regionCode": self.request.region,
            "pageSize": self.request.page_size,
            "locationRestriction": {"rectangle": self.bounds},
        })
    }
}

/// A Places result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub address: String,
    pub types: Vec<String>,
    pub latitude: f64,
    pub longitude: f64,
}

/// The candidates of a Text Search response (results without a location are left out).
pub fn candidates(response: &serde_json::Value) -> Vec<Candidate> {
    response["places"]
        .as_array()
        .map(|places| {
            places
                .iter()
                .filter_map(|p| {
                    Some(Candidate {
                        id: p["id"].as_str()?.to_string(),
                        name: p["displayName"]["text"].as_str().unwrap_or("").to_string(),
                        address: p["formattedAddress"].as_str().unwrap_or("").to_string(),
                        types: p["types"]
                            .as_array()
                            .map(|t| t.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                            .unwrap_or_default(),
                        latitude: p["location"]["latitude"].as_f64()?,
                        longitude: p["location"]["longitude"].as_f64()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, thiserror::Error)]
pub enum PlacesError {
    /// No usable credentials: why.
    #[error("Places is off: {0}")]
    Off(String),
    /// The credentials don't work (a bad key file, a refused token or key).
    #[error("Places refused the credentials: {0}")]
    Unavailable(String),
    /// The request itself was wrong.
    #[error("Places rejected the request: {0}")]
    Rejected(String),
    /// Rate limits, outages, network trouble, after the retries.
    #[error("Places is not answering now: {0}")]
    Transient(String),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Deserialize)]
struct ServiceAccountFile {
    client_email: String,
    private_key: String,
    token_uri: String,
    #[serde(default)]
    project_id: Option<String>,
}

struct ServiceAccount {
    email: String,
    key: jsonwebtoken::EncodingKey,
    token_uri: String,
    project_id: Option<String>,
    /// The access token and when to stop using it (a minute before it expires).
    token: tokio::sync::Mutex<Option<(String, DateTime<Utc>)>>,
}

enum Auth {
    Off(String),
    ApiKey(String),
    ServiceAccount(Box<ServiceAccount>),
}

pub struct PlacesClient {
    http: reqwest::Client,
    auth: Auth,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    scope: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
}

impl PlacesClient {
    /// From the environment variables the settings name: the service-account file, else
    /// the API key. Credentials that can't be used switch Places off with the reason
    /// logged as an error, so the rest of the pipeline keeps running.
    pub fn from_env(settings: &PlacesSettings) -> Result<PlacesClient, PlacesError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| PlacesError::Unavailable(format!("cannot set up the HTTP client: {e}")))?;
        let auth = match Self::auth_from_env(settings) {
            Ok(auth) => auth,
            Err(why) => {
                tracing::error!(why, "Places credentials unusable: Places is off");
                Auth::Off(why)
            }
        };
        if let Auth::Off(why) = &auth {
            tracing::warn!(
                why,
                "Places is off: mentions are resolved by aliases and earlier picks only"
            );
        }
        Ok(PlacesClient { http, auth })
    }

    fn auth_from_env(settings: &PlacesSettings) -> Result<Auth, String> {
        let var = |name: &str| match std::env::var(name) {
            Ok(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_string())),
            Ok(_) | Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(format!("${name} is not valid UTF-8")),
        };
        if let Some(path) = var(&settings.service_account_file_env)? {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read the service-account file {path}: {e}"))?;
            // Compose mounts an empty file (/dev/null) when no key file is configured.
            if !text.trim().is_empty() {
                let file: ServiceAccountFile = serde_json::from_str(&text)
                    .map_err(|e| format!("the service-account file {path} is unusable: {e}"))?;
                let key = jsonwebtoken::EncodingKey::from_rsa_pem(file.private_key.as_bytes())
                    .map_err(|e| format!("the service-account key in {path} is unusable: {e}"))?;
                return Ok(Auth::ServiceAccount(Box::new(ServiceAccount {
                    email: file.client_email,
                    key,
                    token_uri: file.token_uri,
                    project_id: file.project_id,
                    token: tokio::sync::Mutex::new(None),
                })));
            }
        }
        if let Some(key) = var(&settings.api_key_env)? {
            return Ok(Auth::ApiKey(key));
        }
        Ok(Auth::Off(format!(
            "neither ${} (a service-account file) nor ${} (an API key) is set",
            settings.service_account_file_env, settings.api_key_env
        )))
    }

    pub fn is_off(&self) -> bool {
        matches!(self.auth, Auth::Off(..))
    }

    /// The headers that authenticate a request.
    async fn auth_headers(&self, timeout: Duration) -> Result<Vec<(&'static str, String)>, PlacesError> {
        match &self.auth {
            Auth::Off(why) => Err(PlacesError::Off(why.clone())),
            Auth::ApiKey(key) => Ok(vec![("x-goog-api-key", key.clone())]),
            Auth::ServiceAccount(account) => {
                let mut token = account.token.lock().await;
                let now = Utc::now();
                let fresh = match token.as_ref() {
                    Some((value, until)) if now < *until => value.clone(),
                    _ => {
                        let (value, expires_in) = self.exchange(account, now, timeout).await?;
                        // Used until a minute before it expires (half its life if that is short).
                        let keep = (expires_in - 60).max(expires_in / 2).max(0);
                        *token = Some((value.clone(), now + chrono::Duration::seconds(keep)));
                        value
                    }
                };
                let mut headers = vec![("authorization", format!("Bearer {fresh}"))];
                if let Some(project) = &account.project_id {
                    // Bills the service account's project and checks the API is enabled there.
                    headers.push(("x-goog-user-project", project.clone()));
                }
                Ok(headers)
            }
        }
    }

    /// A signed JWT for an access token (OAuth 2.0 JWT bearer grant).
    async fn exchange(
        &self,
        account: &ServiceAccount,
        now: DateTime<Utc>,
        timeout: Duration,
    ) -> Result<(String, i64), PlacesError> {
        let claims = Claims {
            iss: &account.email,
            scope: OAUTH_SCOPE,
            aud: &account.token_uri,
            iat: now.timestamp(),
            exp: now.timestamp() + 3600,
        };
        let jwt = jsonwebtoken::encode(
            &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
            &claims,
            &account.key,
        )
        .map_err(|e| PlacesError::Unavailable(format!("cannot sign the token request: {e}")))?;
        let response = self
            .http
            .post(&account.token_uri)
            .timeout(timeout)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", jwt.as_str()),
            ])
            .send()
            .await
            .map_err(|e| PlacesError::Transient(format!("token request failed: {e}")))?;
        let status = response.status().as_u16();
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|e| PlacesError::Transient(format!("token response unreadable: {e}")))?;
        match (status, body["access_token"].as_str()) {
            // Google's token endpoint always sends expires_in; an hour, its documented
            // lifetime, if it ever doesn't.
            (200, Some(token)) => Ok((token.to_string(), body["expires_in"].as_i64().unwrap_or(3600))),
            (500..=599, _) => Err(PlacesError::Transient(format!("token endpoint HTTP {status}"))),
            _ => Err(PlacesError::Unavailable(format!(
                "token endpoint HTTP {status}: {}",
                body["error_description"]
                    .as_str()
                    .or(body["error"].as_str())
                    .unwrap_or("")
            ))),
        }
    }

    /// One Text Search: the response body (`{"places": [...]}`, or `{}` for none).
    pub async fn search(
        &self,
        settings: &PlacesSettings,
        query: &str,
    ) -> Result<serde_json::Value, PlacesError> {
        let timeout = Duration::from_secs(settings.request.timeout_seconds);
        let url = format!("{}{SEARCH_PATH}", settings.api_url);
        let body = settings.request_body(query);
        let mut last = String::new();
        for attempt in 0..=settings.request.retries {
            let mut request = self
                .http
                .post(&url)
                .timeout(timeout)
                .header("x-goog-fieldmask", FIELD_MASK)
                .json(&body);
            for (name, value) in self.auth_headers(timeout).await? {
                request = request.header(name, value);
            }
            match request.send().await {
                Err(err) => last = format!("request failed: {err}"),
                Ok(response) => {
                    let status = response.status().as_u16();
                    let text = response
                        .text()
                        .await
                        .map_err(|e| PlacesError::Transient(format!("reading the response: {e}")))?;
                    match status {
                        200 => {
                            return serde_json::from_str(&text).map_err(|e| {
                                PlacesError::Transient(format!("the response is not JSON: {e}"))
                            });
                        }
                        401 | 403 => {
                            // A token refused (revoked, or the clock off): get a new one next time.
                            if let Auth::ServiceAccount(account) = &self.auth {
                                *account.token.lock().await = None;
                            }
                            return Err(PlacesError::Unavailable(format!(
                                "HTTP {status}: {}",
                                head(&text)
                            )));
                        }
                        408 | 429 | 500..=599 => last = format!("HTTP {status}: {}", head(&text)),
                        _ => return Err(PlacesError::Rejected(format!("HTTP {status}: {}", head(&text)))),
                    }
                }
            }
            if attempt < settings.request.retries {
                tracing::warn!(attempt, error = %last, "Places call failed; retrying");
                tokio::time::sleep(Duration::from_secs(1u64 << attempt.min(5))).await;
            }
        }
        Err(PlacesError::Transient(last))
    }
}

fn head(text: &str) -> String {
    text.chars().take(300).collect()
}

/// The candidates for a query: from the cache when it has a live answer, else from Places
/// (and then cached: an empty answer for `miss_ttl`, any other for good).
pub async fn lookup(
    pool: &PgPool,
    client: &PlacesClient,
    settings: &PlacesSettings,
    query: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Candidate>, PlacesError> {
    let cached: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT response FROM pipeline.places_cache WHERE query = $1 AND (expires_at IS NULL OR expires_at > $2)",
    )
    .bind(query)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    if let Some(response) = cached {
        return Ok(candidates(&response));
    }
    let response = client.search(settings, query).await?;
    let found = candidates(&response);
    let expires_at = found.is_empty().then(|| now + settings.miss_ttl);
    sqlx::query(
        "INSERT INTO pipeline.places_cache (query, request, response, fetched_at, expires_at)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (query) DO UPDATE SET request = EXCLUDED.request, response = EXCLUDED.response,
             fetched_at = EXCLUDED.fetched_at, expires_at = EXCLUDED.expires_at",
    )
    .bind(query)
    .bind(settings.request_body(query))
    .bind(&response)
    .bind(now)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(found)
}

// --- Name matching (the prototype's rules) ---

/// Dropped before matching: these words are interchangeable in posts ("ngã tư" / "vòng
/// xoay" Hàng Xanh). "cầu" and "chợ" stay: "cầu Sài Gòn" must not match any "Sài Gòn".
const GENERIC_PREFIXES: [&str; 12] = [
    "duong ",
    "pho ",
    "hem ",
    "khu vuc ",
    "khu ",
    "nga tu ",
    "nga ba ",
    "nga sau ",
    "nga nam ",
    "vong xoay ",
    "bung binh ",
    "giao lo ",
];

/// Folded, spaces collapsed: how place names are compared and keyed.
pub fn squash(text: &str) -> String {
    fold(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A folded unit name without the word for its level: "xa binh khanh" → "binh khanh".
pub fn unit_name(folded: &str) -> &str {
    UNIT_WORDS
        .iter()
        .find_map(|w| folded.strip_prefix(w))
        .unwrap_or(folded)
}

/// Folded, with Google's "Đ." (đường) abbreviation in addresses removed.
fn match_text(text: &str) -> String {
    let folded = fold(text);
    let mut out = String::with_capacity(folded.len());
    let mut rest = folded.as_str();
    while let Some(i) = rest.find("d.") {
        let at_word_start = rest[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        out.push_str(&rest[..i]);
        if at_word_start {
            rest = rest[i + 2..].trim_start();
        } else {
            out.push_str("d.");
            rest = &rest[i + 2..];
        }
    }
    out.push_str(rest);
    out
}

/// Without a leading house number ("208 ", "12a ", "45/3 "): the prototype's
/// `^\d+[a-z]?(?:/\d+[a-z]?)*\s+`. Only ASCII is stepped over, so the slice is on a
/// character boundary.
fn strip_house_number(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut i = 0;
    loop {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return text;
        }
        if i < bytes.len() && bytes[i].is_ascii_lowercase() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'/' {
            i += 1;
            continue;
        }
        break;
    }
    let rest = &text[i..];
    if rest.starts_with(char::is_whitespace) {
        rest.trim_start()
    } else {
        text
    }
}

/// "208 đường Nguyễn Hữu Cảnh, Bình Thạnh" → "nguyen huu canh": the words a candidate must
/// contain. Empty when too short to tell places apart ("an", "q1").
pub fn place_core(place: &str) -> String {
    let first = place.split(',').next().unwrap_or("");
    let text = match_text(first);
    let mut core = strip_house_number(text.trim());
    for prefix in GENERIC_PREFIXES {
        if let Some(rest) = core.strip_prefix(prefix) {
            core = rest;
            break;
        }
    }
    let core = strip_house_number(core).trim();
    if core.chars().count() >= 4 {
        core.to_string()
    } else {
        String::new()
    }
}

/// `core` as whole words in `text` (both folded).
fn contains_words(text: &str, core: &str) -> bool {
    let mut from = 0;
    while let Some(i) = text[from..].find(core) {
        let start = from + i;
        let end = start + core.len();
        let before = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after = text[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before && after {
            return true;
        }
        from = start + core.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// What the candidates say about a mention.
#[derive(Debug, Clone, PartialEq)]
pub enum Matched {
    /// They name it, and all where they name it agree: this one.
    One(Candidate),
    /// They name it in places too far apart, or none names it: someone must pick.
    Unsure,
}

/// Places result types that are areas (wards, communes, districts).
pub const AREA_TYPES: [&str; 6] = [
    "political",
    "locality",
    "sublocality",
    "sublocality_level_1",
    "administrative_area_level_2",
    "administrative_area_level_3",
];

/// The words that name an administrative unit's level, before its name.
const UNIT_WORDS: [&str; 7] = [
    "phuong ",
    "xa ",
    "thi tran ",
    "quan ",
    "huyen ",
    "thi xa ",
    "thanh pho ",
];

/// For an area mention ("xã Bình Khánh"), the first area result named exactly that without
/// its unit word ("Bình Khánh"), ahead of offices and bus stops named after it. Otherwise
/// the prototype's rule: address matches win over name matches (a shop *named* "93
/// Nguyễn Hữu Cảnh" can sit on another street; landmarks match only by name). One place
/// when the matching candidates all lie within `within_m` of the first.
pub fn match_candidates(place: &str, area: bool, found: &[Candidate], within_m: f64) -> Matched {
    let core = place_core(place);
    if core.is_empty() {
        return Matched::Unsure;
    }
    if area {
        let name = unit_name(&core);
        let unit = found.iter().find(|c| {
            c.types.iter().any(|t| AREA_TYPES.contains(&t.as_str())) && match_text(&c.name).trim() == name
        });
        if let Some(unit) = unit {
            return Matched::One(unit.clone());
        }
    }
    let by_address: Vec<&Candidate> = found
        .iter()
        .filter(|c| contains_words(&match_text(&c.address), &core))
        .collect();
    let matching = if by_address.is_empty() {
        found
            .iter()
            .filter(|c| contains_words(&match_text(&c.name), &core))
            .collect()
    } else {
        by_address
    };
    match matching.split_first() {
        Some((first, rest)) if rest.iter().all(|c| distance_m(first, c) <= within_m) => {
            Matched::One((*first).clone())
        }
        _ => Matched::Unsure,
    }
}

/// Great-circle distance in metres.
pub fn distance_m(a: &Candidate, b: &Candidate) -> f64 {
    let r = 6_371_000.0;
    let (la1, la2) = (a.latitude.to_radians(), b.latitude.to_radians());
    let dla = la2 - la1;
    let dlo = (b.longitude - a.longitude).to_radians();
    let h = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
    2.0 * r * h.sqrt().asin()
}
