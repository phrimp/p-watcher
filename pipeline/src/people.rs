//! People and contacts (docs/specs/categories.md, "People and contacts (private schema)").
//!
//! An answer names people by the `people` shape of `understand/5`: each with a name, a role
//! and contacts whose values are contact tokens (`[số điện thoại 1]`) or, for what isn't
//! masked (handles, links), the value as written. [`write`] puts the real values back
//! from the item's [`TokenMap`] and replaces the item version's rows in the `private`
//! schema, through `private.replace_item_people`: the pipeline's role may write there but
//! never read.
//!
//! A token the item doesn't have is an error ([`PeopleError::UnknownToken`]), which the
//! caller treats as an invalid answer. Values are normalised: phones (and Zalo numbers) as
//! `+84…`, emails and handles in lower case without `@`, links as written.
//!
//! [`gate_contacts`]: the contacts the quality gate finds by regex in a flagged item.

use std::collections::HashSet;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use crate::normalize::{Masker, TokenMap, normalise_phone};

/// A person's role in an item.
pub const ROLES: [&str; 8] = [
    "seller",
    "landlord",
    "employer",
    "recruiter",
    "organizer",
    "service_provider",
    "scammer_suspect",
    "other",
];
/// What a contact is.
pub const KINDS: [&str; 6] = ["phone", "zalo", "facebook", "telegram", "email", "url"];

/// A person in an answer's `people`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    /// Empty: the contacts have no clear owner.
    pub name: String,
    pub role: String,
    pub contacts: Vec<Contact>,
}

/// A contact: its kind and its value, a token or as written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contact {
    pub kind: String,
    pub value: String,
}

/// Who gave the people.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Llm,
    Rule,
    Review,
    /// The quality gate's regexes, for a flagged item: contacts only, no person.
    GateRegex,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Llm => "llm",
            Source::Rule => "rule",
            Source::Review => "review",
            Source::GateRegex => "gate_regex",
        }
    }
}

/// The rows an item version gets, with real values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rows {
    pub people: Vec<PersonRow>,
    pub contacts: Vec<ContactRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonRow {
    pub name: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContactRow {
    /// The person's index in `people`; `None`: nobody's (the gate's).
    pub person: Option<usize>,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, thiserror::Error)]
pub enum PeopleError {
    #[error("contact token {0} is not in the item")]
    UnknownToken(String),
    #[error("{0}")]
    Invalid(String),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

// Patterns compiled once. A failure here is a bug in a literal, caught by every test run.
#[allow(clippy::expect_used)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in pattern must compile")
}

/// Anything written like a contact token, numbered or not (an unnumbered one is unknown).
static TOKEN: LazyLock<Regex> = LazyLock::new(|| compile(r"\[(?:số điện thoại|email|biển số)(?: \d+)?\]"));
static PHONE_TOKEN: LazyLock<Regex> = LazyLock::new(|| compile(r"\[số điện thoại \d+\]"));
static EMAIL_TOKEN: LazyLock<Regex> = LazyLock::new(|| compile(r"\[email \d+\]"));
/// Something written like a token in folded text (no accents, lower case, any spacing):
/// `[Số điện thoại 1]`, `[so dien thoai 1]`. What isn't exactly a masker's token is a
/// token the item doesn't have.
static TOKEN_LIKE: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\[\s*(?:so\s*dien\s*thoai|e-?mail|bien\s*so)(?:\s*\d+)?\s*\]"));
/// "Zalo 0900…", "zalo: @handle", "zalo.me/0900…", "zalo.me/handle" (after masking).
static ZALO: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?i)\bzalo(?:\.me/|\s*:?\s*)(\[số điện thoại \d+\]|@[a-z0-9_.]{3,})|\bzalo\.me/([a-z0-9_.]{3,})",
    )
});
/// "t.me/handle", "Telegram @handle", "tele: @handle".
static TELEGRAM: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"(?i)\bt\.me/([a-z0-9_]{3,32})|\b(?:telegram|tele|tg)\s*:?\s*@([a-z0-9_]{3,32})")
});
static URL: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"(?i)\bhttps?://[^\s<>"'()\[\]]+|\bwww\.[^\s<>"'()\[\]]+"#));

/// What the gate found in an item: contacts (tokens for phones and emails) and the item's
/// token map.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub contacts: Vec<Contact>,
    pub tokens: TokenMap,
}

/// The contacts a flagged item shows, found by regex in its display text: phones (the
/// normalizer's pattern) and emails, as their tokens; Zalo numbers (their phone's token)
/// and handles; Telegram handles; links (but `t.me` and `zalo.me` ones, already handles,
/// except a Zalo group's `zalo.me/g/…`). Each once, in that order.
pub fn gate_contacts(display_text: &str) -> Found {
    let mut masker = Masker::default();
    let masked = masker.mask(display_text);
    let tokens = masker.into_tokens();
    let mut contacts = Vec::new();
    let mut add = |kind: &str, value: &str| {
        // A handle ends before a full stop ("nhắn zalo.me/ten.shop.").
        let value = if matches!(kind, "zalo" | "telegram") {
            value.trim_end_matches('.')
        } else {
            value
        };
        let contact = Contact {
            kind: kind.to_string(),
            value: value.to_string(),
        };
        // Nothing found here may fail the item: a contact that wouldn't be written (blank,
        // `@` only, an unknown token; only the masker's tokens look like tokens, but all
        // the same) is logged and left out.
        if let Err(err) = resolve(&[], std::slice::from_ref(&contact), &tokens) {
            tracing::warn!(%err, kind, "a contact the gate found is left out");
            return;
        }
        if !contacts.contains(&contact) {
            contacts.push(contact);
        }
    };
    for m in PHONE_TOKEN.find_iter(&masked) {
        add("phone", m.as_str());
    }
    for m in EMAIL_TOKEN.find_iter(&masked) {
        add("email", m.as_str());
    }
    for caps in ZALO.captures_iter(&masked) {
        if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
            add("zalo", m.as_str());
        }
    }
    for caps in TELEGRAM.captures_iter(&masked) {
        if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
            add("telegram", m.as_str());
        }
    }
    for m in URL.find_iter(&masked) {
        let url = m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = host.to_lowercase();
        // t.me and zalo.me links are handles (found above), but a Zalo group's is a link.
        let handle_link = matches!(host.as_str(), "t.me" | "www.t.me")
            || (matches!(host.as_str(), "zalo.me" | "www.zalo.me") && !path.starts_with("g/"));
        if !handle_link {
            add("url", url);
        }
    }
    Found { contacts, tokens }
}

/// The fields of `people` are from their lists and no contact is blank: what can be
/// checked without the item (its tokens are checked by [`resolve`]).
pub fn check(people: &[Person]) -> Result<(), String> {
    for person in people {
        if !ROLES.contains(&person.role.as_str()) {
            return Err(format!(
                "role {:?} is not one of {}",
                person.role,
                ROLES.join(", ")
            ));
        }
        if TOKEN.is_match(&person.name) {
            return Err(format!("a person's name is a contact token: {:?}", person.name));
        }
        for c in &person.contacts {
            if !KINDS.contains(&c.kind.as_str()) {
                return Err(format!(
                    "contact kind {:?} is not one of {}",
                    c.kind,
                    KINDS.join(", ")
                ));
            }
            if c.value.trim().trim_start_matches('@').is_empty() {
                return Err(format!("a {} contact is blank", c.kind));
            }
            shape(&c.kind, &c.value).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The first phone or email token in a text, written exactly or nearly
/// (`[số điện thoại 1]`, `[So dien thoai 1]`, `[email]`); plates aren't contacts.
pub fn contact_token_in(text: &str) -> Option<String> {
    TOKEN_LIKE
        .find_iter(&crate::normalize::fold(text))
        .map(|m| m.as_str().to_string())
        .find(|t| !t.contains("bien"))
}

/// What a contact's value may be, by its kind: a phone is exactly a phone token, an email
/// exactly an email token, a Zalo contact a phone token or a handle; the other kinds (and
/// a handle) hold no token at all, and a plate token is never a contact. Text written like a
/// token that isn't exactly one of the masker's (`[Số điện thoại 1]`, `[so dien thoai 1]`,
/// `[số điện thoại]`) is a token the item doesn't have.
fn shape(kind: &str, value: &str) -> Result<(), PeopleError> {
    let value = value.trim();
    let tokens: Vec<&str> = TOKEN.find_iter(value).map(|m| m.as_str()).collect();
    if let Some(unnumbered) = tokens.iter().find(|t| !t.chars().any(|c| c.is_ascii_digit())) {
        return Err(PeopleError::UnknownToken((*unnumbered).to_string()));
    }
    let rest = TOKEN.replace_all(value, " ");
    if let Some(near) = TOKEN_LIKE.find(&crate::normalize::fold(&rest)) {
        return Err(PeopleError::UnknownToken(near.as_str().to_string()));
    }
    if tokens
        .iter()
        .any(|t| t.starts_with(&format!("[{}", crate::normalize::PLATE_TOKEN)))
    {
        return Err(PeopleError::Invalid(format!(
            "a licence plate is never a contact: {value:?}"
        )));
    }
    let whole = |pattern: &Regex| {
        pattern
            .find(value)
            .is_some_and(|m| m.start() == 0 && m.end() == value.len())
    };
    let fits = match kind {
        "phone" => whole(&PHONE_TOKEN),
        "email" => whole(&EMAIL_TOKEN),
        "zalo" => tokens.is_empty() || whole(&PHONE_TOKEN),
        _ => tokens.is_empty(),
    };
    if fits {
        Ok(())
    } else {
        let wanted = match kind {
            "phone" => "exactly a phone token ([số điện thoại 1])",
            "email" => "exactly an email token ([email 1])",
            "zalo" => "a phone token or a handle",
            _ => "written as it is, never a token",
        };
        Err(PeopleError::Invalid(format!(
            "the {kind} contact must be {wanted}, not {value:?}"
        )))
    }
}

/// The rows for `people` and for contacts of nobody (`loose`), tokens swapped for the item's
/// real values and values normalised; identical contacts of one person kept once.
pub fn resolve(people: &[Person], loose: &[Contact], tokens: &TokenMap) -> Result<Rows, PeopleError> {
    let mut rows = Rows::default();
    let mut seen = HashSet::new();
    let mut contact = |person: Option<usize>, c: &Contact, rows: &mut Rows| -> Result<(), PeopleError> {
        if !KINDS.contains(&c.kind.as_str()) {
            return Err(PeopleError::Invalid(format!(
                "contact kind {:?} is not one of {}",
                c.kind,
                KINDS.join(", ")
            )));
        }
        shape(&c.kind, &c.value)?;
        let value = normalise(&c.kind, &real_value(&c.value, tokens)?);
        if value.is_empty() {
            return Err(PeopleError::Invalid(format!("a {} contact is blank", c.kind)));
        }
        if seen.insert((person, c.kind.clone(), value.clone())) {
            rows.contacts.push(ContactRow {
                person,
                kind: c.kind.clone(),
                value,
            });
        }
        Ok(())
    };
    for (index, person) in people.iter().enumerate() {
        if !ROLES.contains(&person.role.as_str()) {
            return Err(PeopleError::Invalid(format!(
                "role {:?} is not one of {}",
                person.role,
                ROLES.join(", ")
            )));
        }
        if TOKEN.is_match(&person.name) {
            return Err(PeopleError::Invalid(format!(
                "a person's name is a contact token: {:?}",
                person.name
            )));
        }
        rows.people.push(PersonRow {
            name: person.name.trim().to_string(),
            role: person.role.clone(),
        });
        for c in &person.contacts {
            contact(Some(index), c, &mut rows)?;
        }
    }
    for c in loose {
        contact(None, c, &mut rows)?;
    }
    Ok(rows)
}

/// The value with every token in it replaced by what it stands for.
fn real_value(value: &str, tokens: &TokenMap) -> Result<String, PeopleError> {
    let mut out = String::with_capacity(value.len());
    let mut last = 0;
    for m in TOKEN.find_iter(value) {
        let real = tokens
            .get(m.as_str())
            .ok_or_else(|| PeopleError::UnknownToken(m.as_str().to_string()))?;
        out.push_str(&value[last..m.start()]);
        out.push_str(real);
        last = m.end();
    }
    out.push_str(&value[last..]);
    Ok(out)
}

fn normalise(kind: &str, value: &str) -> String {
    let value = value.trim();
    let is_number = !value.is_empty()
        && value.chars().any(|c| c.is_ascii_digit())
        && value.chars().all(|c| c.is_ascii_digit() || " .+-()".contains(c));
    match kind {
        "phone" => normalise_phone(value),
        "zalo" if is_number => normalise_phone(value),
        "zalo" | "telegram" | "facebook" => {
            value.trim_start_matches('@').trim_end_matches('.').to_lowercase()
        }
        "email" => value.to_lowercase(),
        _ => value.to_string(),
    }
}

/// Replaces the item version's people and contacts with `people` and `loose`, their tokens
/// read with `tokens`. Nothing is written when a token is unknown or a field invalid.
#[allow(clippy::too_many_arguments)]
pub async fn write(
    conn: &mut PgConnection,
    raw_item_id: i64,
    source: Source,
    decision: &str,
    now: DateTime<Utc>,
    people: &[Person],
    loose: &[Contact],
    tokens: &TokenMap,
) -> Result<Rows, PeopleError> {
    let rows = resolve(people, loose, tokens)?;
    replace(conn, raw_item_id, source, decision, now, &rows).await?;
    Ok(rows)
}

/// Replaces the item version's rows as a whole (none: its rows are removed).
pub async fn replace(
    conn: &mut PgConnection,
    raw_item_id: i64,
    source: Source,
    decision: &str,
    now: DateTime<Utc>,
    rows: &Rows,
) -> Result<(), sqlx::Error> {
    let people = serde_json::to_value(&rows.people).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    let contacts = serde_json::to_value(&rows.contacts).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    sqlx::query("SELECT private.replace_item_people($1, $2, $3, $4, $5, $6)")
        .bind(raw_item_id)
        .bind(source.as_str())
        .bind(decision)
        .bind(now)
        .bind(people)
        .bind(contacts)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// How many people and contacts are stored, never what they are (ops status).
pub async fn counts(pool: &sqlx::PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT people, contacts FROM private.counts()")
        .fetch_one(pool)
        .await
}
