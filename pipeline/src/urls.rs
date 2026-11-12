//! Target URLs (docs/specs/context-requests.md, "Targets"): one form per page, so a link a
//! platform offers (normalized by ingestion, `observe.ingest.urls`) and the same link found
//! in a text are one target. Both follow the cases in `tests/cases/urls.yaml`:
//! - http(s) with a host only; anything else is no target;
//! - scheme and host in lower case, default ports dropped, a root path as `/`, fragments and
//!   tracking parameters removed;
//! - Facebook's outbound redirect (`l.facebook.com/l.php?u=`) unwrapped;
//! - Facebook's hosts (web., m., mbasic., bare) as `https://www.facebook.com`.

use std::sync::LazyLock;

use regex::Regex;
use reqwest::Url;

const FACEBOOK_HOSTS: [&str; 5] = [
    "facebook.com",
    "www.facebook.com",
    "web.facebook.com",
    "m.facebook.com",
    "mbasic.facebook.com",
];
const REDIRECT_HOSTS: [&str; 2] = ["l.facebook.com", "lm.facebook.com"];
const TRACKING: [&str; 11] = [
    "fbclid", "gclid", "gbraid", "wbraid", "dclid", "msclkid", "mc_cid", "mc_eid", "zarsrc", "_ga", "igshid",
];

/// The normalized form of a link, or `None` when it isn't a fetchable page.
pub fn normalize(link: &str) -> Option<String> {
    normalize_at(link, 0)
}

fn normalize_at(link: &str, depth: u8) -> Option<String> {
    let mut url = Url::parse(link.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_lowercase();
    if host.is_empty() {
        return None;
    }
    if REDIRECT_HOSTS.contains(&host.as_str()) && url.path() == "/l.php" && depth == 0 {
        let target = url
            .query_pairs()
            .find(|(k, _)| k == "u")
            .map(|(_, v)| v.into_owned())?;
        return normalize_at(&target, 1);
    }
    if FACEBOOK_HOSTS.contains(&host.as_str()) {
        url.set_scheme("https").ok()?;
        url.set_host(Some("www.facebook.com")).ok()?;
        url.set_port(None).ok()?;
    }
    url.set_fragment(None);
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let kept: Vec<&(String, String)> = pairs
        .iter()
        .filter(|(k, _)| {
            let k = k.to_lowercase();
            !TRACKING.contains(&k.as_str()) && !k.starts_with("utm_")
        })
        .collect();
    if kept.len() != pairs.len() {
        if kept.is_empty() {
            url.set_query(None);
        } else {
            url.query_pairs_mut()
                .clear()
                .extend_pairs(kept.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        }
    }
    Some(url.to_string())
}

#[allow(clippy::expect_used)]
static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https?://[^\s<>()\[\]{}]+").expect("built-in pattern"));

/// The links written in a text, normalized, in order, without repeats.
pub fn links_in(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for m in LINK.find_iter(text) {
        // Sentence punctuation after a link isn't part of it.
        let raw = m
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?', '"', '\'']);
        if let Some(url) = normalize(raw)
            && !found.contains(&url)
        {
            found.push(url);
        }
    }
    found
}
