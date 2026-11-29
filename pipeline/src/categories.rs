//! Groups and categories (docs/specs/categories.md, "Groups and categories").
//!
//! - [`Group`]: the closed set of groups, in code, because behaviour hangs off them: whether
//!   their items are published, grouped into multi-item stories, need `people` in the
//!   answer, and are shown by default.
//! - [`Categories`]: the category list of `config/categories.yaml`: ids `group/name`, VI and
//!   EN labels, a pin colour, lifetimes (each group's default and per-category overrides)
//!   and, for news, the story window.
//! - [`CategoryFile`]: the file as the stages read it: reloaded like the other settings
//!   files, and an edit that removes a category still in use (a live story, a stored
//!   understanding, an understand example or rule) is refused, the last list kept.
//! - [`from_legacy`]: the 8 ids of before the groups (`traffic`) as `news/traffic`. The live
//!   prompt (`understand/4`), recorded answers and older golden files still give them.
//! - [`add_category`] and [`write_atomically`]: an approved proposal written into the file
//!   (K.6, [`crate::proposals`]): one more line, everything else as it was.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::PgConnection;

use crate::config::{ConfigFileError, decode_yaml, settings_hash};
use crate::reload::{CHECK_EVERY, LoadError, Reloading};

/// The category ids of before the groups, all news.
pub const LEGACY_IDS: [&str; 8] = [
    "incident",
    "traffic",
    "utilities",
    "notice",
    "weather",
    "infrastructure",
    "community",
    "other",
];

/// An old bare id (`traffic`) as its news category (`news/traffic`); any other id as it is.
pub fn from_legacy(id: &str) -> String {
    if LEGACY_IDS.contains(&id) {
        format!("news/{id}")
    } else {
        id.to_string()
    }
}

/// For `#[serde(deserialize_with)]`: a category id, old bare ids taken as news.
pub fn deserialize_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let id = String::deserialize(deserializer)?;
    Ok(from_legacy(&id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// Things that happen: grouped into stories with corroboration; shown by default.
    News,
    /// Something a resident can go to, with a time and a place: its own story.
    WhatsOn,
    /// Rentals, jobs, for sale, services: its own story.
    Classified,
    /// Scam, spam, adult: never published.
    Flagged,
}

/// What a group's story lifetime counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifetimeFrom {
    /// The last report (or, once resolving, the report that said it was over).
    LastReport,
    /// The start the post gives (until its stated end, when it gives one).
    Start,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::News, Group::WhatsOn, Group::Classified, Group::Flagged];

    pub fn id(self) -> &'static str {
        match self {
            Group::News => "news",
            Group::WhatsOn => "whats_on",
            Group::Classified => "classified",
            Group::Flagged => "flagged",
        }
    }

    pub fn from_id(id: &str) -> Option<Group> {
        Group::ALL.into_iter().find(|g| g.id() == id)
    }

    /// Whether its items reach the read model (`flagged`: never).
    pub fn published(self) -> bool {
        self != Group::Flagged
    }

    /// Whether story assembly may put its items in a story with others (`news` only;
    /// `whats_on` and `classified` items are one-item stories).
    pub fn assembled(self) -> bool {
        self == Group::News
    }

    /// Whether the understand answer must list `people` (all but `news`).
    pub fn people_required(self) -> bool {
        self != Group::News
    }

    /// Whether clients show it when the user hasn't chosen (`news` only).
    pub fn shown_by_default(self) -> bool {
        self == Group::News
    }

    /// What its stories' lifetime counts from; `None`: never a story (`flagged`).
    pub fn lifetime_from(self) -> Option<LifetimeFrom> {
        match self {
            Group::News | Group::Classified => Some(LifetimeFrom::LastReport),
            Group::WhatsOn => Some(LifetimeFrom::Start),
            Group::Flagged => None,
        }
    }
}

/// The group of a category id (`group/name`), when it names a known group.
pub fn group_of(id: &str) -> Option<Group> {
    id.split_once('/').and_then(|(group, _)| Group::from_id(group))
}

/// The form every category id has: a known group, `/`, a name in lower case (letters,
/// digits, `_`, starting with a letter).
pub fn check_id(id: &str) -> Result<Group, String> {
    let Some((group, name)) = id.split_once('/') else {
        return Err(format!("category {id:?} is not group/name"));
    };
    let Some(group) = Group::from_id(group) else {
        let known: Vec<&str> = Group::ALL.iter().map(|g| g.id()).collect();
        return Err(format!(
            "category {id:?}: the group is not one of {}",
            known.join(", ")
        ));
    };
    let mut chars = name.chars();
    let slug = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !slug {
        return Err(format!(
            "category {id:?}: the name must be lower-case letters, digits and _"
        ));
    }
    Ok(group)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GroupFile {
    lifetime_minutes: Option<u32>,
    window_hours: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CategoryEntry {
    id: String,
    label_vi: String,
    label_en: String,
    colour: String,
    /// One line for the understand prompt (`understand/5`): what the category covers.
    #[serde(default)]
    definition: Option<String>,
    lifetime_minutes: Option<u32>,
    window_hours: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    groups: BTreeMap<Group, GroupFile>,
    categories: Vec<CategoryEntry>,
}

/// One category, with its group's defaults filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    pub id: String,
    pub group: Group,
    pub label_vi: String,
    pub label_en: String,
    /// `#rrggbb`.
    pub colour: String,
    /// What it covers, in one line, for the understand prompt; empty when the file gives
    /// none (the prompt then shows the English label).
    pub definition: String,
    /// How long its stories stay live; `None` for `flagged` (never a story).
    pub lifetime: Option<Duration>,
    /// How far before its first or after its last report a story takes items (news only).
    pub window: Option<Duration>,
}

/// The category list in force.
#[derive(Debug, Clone)]
pub struct Categories {
    /// In the file's order.
    list: Vec<Category>,
    /// Hash of the parsed file, for the stage versions.
    pub hash: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CategoriesError {
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("{path}: {problem}")]
    Invalid { path: PathBuf, problem: String },
}

impl Categories {
    pub fn from_file(path: &Path) -> Result<Categories, LoadError<CategoriesError>> {
        let bytes = std::fs::read(path).map_err(|source| LoadError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Categories::from_bytes(path, bytes).map_err(LoadError::Parse)
    }

    /// `path` only names the file in errors.
    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Categories, CategoriesError> {
        let file: File = decode_yaml(path, bytes)?;
        let invalid = |problem: String| CategoriesError::Invalid {
            path: path.to_path_buf(),
            problem,
        };
        if file.version != 1 {
            return Err(invalid("version must be 1".into()));
        }
        for group in Group::ALL {
            let Some(settings) = file.groups.get(&group) else {
                return Err(invalid(format!("groups.{} is missing", group.id())));
            };
            match (group.lifetime_from(), settings.lifetime_minutes) {
                (Some(_), None | Some(0)) => {
                    return Err(invalid(format!(
                        "groups.{}.lifetime_minutes must be at least 1",
                        group.id()
                    )));
                }
                (None, Some(_)) => {
                    return Err(invalid(format!(
                        "groups.{}: never a story, so no lifetime_minutes",
                        group.id()
                    )));
                }
                _ => {}
            }
            match (group.assembled(), settings.window_hours) {
                (true, None) => {
                    return Err(invalid(format!("groups.{}.window_hours is missing", group.id())));
                }
                (false, Some(_)) => {
                    return Err(invalid(format!(
                        "groups.{}: one-item stories, so no window_hours",
                        group.id()
                    )));
                }
                _ => {}
            }
        }
        let mut seen = HashSet::new();
        let mut list = Vec::with_capacity(file.categories.len());
        for entry in &file.categories {
            let group = check_id(&entry.id).map_err(&invalid)?;
            if !seen.insert(entry.id.as_str()) {
                return Err(invalid(format!("category {:?} is listed twice", entry.id)));
            }
            if entry.label_vi.trim().is_empty() || entry.label_en.trim().is_empty() {
                return Err(invalid(format!(
                    "category {:?}: both labels are needed",
                    entry.id
                )));
            }
            let colour = entry.colour.strip_prefix('#').unwrap_or("");
            if colour.len() != 6 || !colour.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(invalid(format!(
                    "category {:?}: colour must be #rrggbb",
                    entry.id
                )));
            }
            let defaults = &file.groups[&group];
            if group.lifetime_from().is_none() && entry.lifetime_minutes.is_some() {
                return Err(invalid(format!(
                    "category {:?}: never a story, so no lifetime_minutes",
                    entry.id
                )));
            }
            if entry.lifetime_minutes == Some(0) {
                return Err(invalid(format!(
                    "category {:?}: lifetime_minutes must be at least 1",
                    entry.id
                )));
            }
            if !group.assembled() && entry.window_hours.is_some() {
                return Err(invalid(format!(
                    "category {:?}: one-item stories, so no window_hours",
                    entry.id
                )));
            }
            list.push(Category {
                id: entry.id.clone(),
                group,
                label_vi: entry.label_vi.trim().to_string(),
                label_en: entry.label_en.trim().to_string(),
                colour: entry.colour.to_ascii_lowercase(),
                definition: entry
                    .definition
                    .as_deref()
                    .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
                    .unwrap_or_default(),
                lifetime: entry
                    .lifetime_minutes
                    .or(defaults.lifetime_minutes)
                    .map(|m| Duration::minutes(i64::from(m))),
                window: entry
                    .window_hours
                    .or(defaults.window_hours)
                    .map(|h| Duration::hours(i64::from(h))),
            });
        }
        if let Some(group) = Group::ALL
            .into_iter()
            .find(|g| !seen.contains(format!("{}/other", g.id()).as_str()))
        {
            return Err(invalid(format!(
                "{}/other is missing: every group keeps its other",
                group.id()
            )));
        }
        let hash = settings_hash(path, &file, &[])?;
        Ok(Categories { list, hash })
    }

    pub fn all(&self) -> &[Category] {
        &self.list
    }

    /// The category of `id`; an old bare id (stored by a pipeline built before the groups)
    /// is looked up as its news category.
    pub fn get(&self, id: &str) -> Option<&Category> {
        let id = from_legacy(id);
        self.list.iter().find(|c| c.id == id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// The category is in the list (an answer's, a rule's, a settings file's).
    pub fn check(&self, id: &str) -> Result<(), String> {
        if self.contains(id) {
            Ok(())
        } else {
            Err(format!("category {id:?} is not in categories.yaml"))
        }
    }

    /// How long a story of `category` stays live. A category no longer listed lives as its
    /// group's `other`, else as `news/other`.
    pub fn lifetime(&self, category: &str) -> Duration {
        self.fallback(category)
            .and_then(|c| c.lifetime)
            .unwrap_or_else(Duration::zero)
    }

    /// How far before its first or after its last report a story of `category` takes
    /// items (none for one-item stories).
    pub fn window(&self, category: &str) -> Duration {
        self.fallback(category)
            .and_then(|c| c.window)
            .unwrap_or_else(Duration::zero)
    }

    /// The widest story window, for the candidate query.
    pub fn widest_window(&self) -> Duration {
        self.list
            .iter()
            .filter_map(|c| c.window)
            .max()
            .unwrap_or_else(Duration::zero)
    }

    /// A category id that is in the list: `id` itself (an old bare id as its news
    /// category), else its group's `other`, else `news/other`.
    pub fn listed_or_other(&self, id: &str) -> String {
        self.fallback(id)
            .map_or_else(|| "news/other".to_string(), |c| c.id.clone())
    }

    fn fallback(&self, category: &str) -> Option<&Category> {
        let category = from_legacy(category);
        self.get(&category)
            .or_else(|| group_of(&category).and_then(|g| self.get(&format!("{}/other", g.id()))))
            .or_else(|| self.get("news/other"))
    }
}

/// A category to add to the file (an approved proposal).
#[derive(Debug, Clone)]
pub struct NewCategory<'a> {
    /// `group/name`.
    pub id: &'a str,
    pub label_vi: &'a str,
    pub label_en: &'a str,
    /// `#rrggbb`; `None`: its group's `other`'s colour.
    pub colour: Option<&'a str>,
    /// One line for the understand prompt; `None`: the prompt shows the English label.
    pub definition: Option<&'a str>,
}

#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error("{0}")]
    Refused(String),
    #[error("{path}: no line `- {{id: {other}, …}}` to add the category before")]
    NoOther { path: PathBuf, other: String },
    #[error("the file with the category added doesn't load: {0}")]
    Invalid(#[from] CategoriesError),
}

/// `text` (the file at `path`, as read) with `new` added: one line, before its group's
/// `other` (the prompt lists a group's categories in the file's order, `other` last), in
/// the file's one-line form with the labels quoted. Every other byte stays as it was:
/// comments, layout, the other lines. The result is checked as the stages load it.
pub fn add_category(path: &Path, text: &str, new: &NewCategory<'_>) -> Result<String, AddError> {
    let refused = |why: String| AddError::Refused(why);
    let group = check_id(new.id).map_err(refused)?;
    let (_, name) = new.id.split_once('/').unwrap_or_default();
    if name == "other" {
        return Err(refused(format!("{}: every group has its other already", new.id)));
    }
    let list = Categories::from_bytes(path, text.as_bytes().to_vec())?;
    if list.all().iter().any(|c| c.id == new.id) {
        return Err(refused(format!("{} is already in categories.yaml", new.id)));
    }
    for label in [new.label_vi, new.label_en] {
        if label.trim().is_empty() {
            return Err(refused("both labels are needed".into()));
        }
        if label.chars().any(char::is_control) {
            return Err(refused(format!("{label:?}: a label is one line of text")));
        }
    }
    let other_id = format!("{}/other", group.id());
    let colour = match new.colour {
        Some(colour) => colour.to_string(),
        None => list.get(&other_id).map(|c| c.colour.clone()).unwrap_or_default(),
    };
    let hex = colour.strip_prefix('#').unwrap_or("");
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(refused(format!("colour {colour:?} must be #rrggbb")));
    }
    // The group's other's line: `<indent>- {id: <group>/other, …`.
    let mut at = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let rest = line.trim_start();
        let indent = &line[..line.len() - rest.len()];
        let id = rest
            .strip_prefix('-')
            .map(str::trim_start)
            .and_then(|r| r.strip_prefix('{'))
            .map(str::trim_start)
            .and_then(|r| r.strip_prefix("id:"))
            .map(|r| r.trim_start().trim_start_matches(['\'', '"']));
        if id.is_some_and(|id| {
            id.strip_prefix(other_id.as_str())
                .is_some_and(|after| after.starts_with([',', '\'', '"', ' ', '}']))
        }) {
            at = Some((offset, indent.to_string()));
            break;
        }
        offset += line.len();
    }
    let Some((at, indent)) = at else {
        return Err(AddError::NoOther {
            path: path.to_path_buf(),
            other: other_id,
        });
    };
    if let Some(definition) = new.definition
        && (definition.trim().is_empty() || definition.chars().any(char::is_control))
    {
        return Err(refused(format!(
            "{definition:?}: a definition is one line of text"
        )));
    }
    let quote = |s: &str| format!("'{}'", s.trim().replace('\'', "''"));
    let definition = new
        .definition
        .map_or_else(String::new, |d| format!(", definition: {}", quote(d)));
    let line = format!(
        "{indent}- {{id: {}, label_vi: {}, label_en: {}, colour: '{colour}'{definition}}}\n",
        new.id,
        quote(new.label_vi),
        quote(new.label_en),
    );
    let mut written = String::with_capacity(text.len() + line.len());
    written.push_str(&text[..at]);
    written.push_str(&line);
    written.push_str(&text[at..]);
    let checked = Categories::from_bytes(path, written.as_bytes().to_vec())?;
    let reads_back = checked.all().iter().find(|c| c.id == new.id).is_some_and(|c| {
        c.label_vi == new.label_vi.trim()
            && c.label_en == new.label_en.trim()
            && c.colour == colour.to_ascii_lowercase()
            && new
                .definition
                .is_none_or(|d| c.definition == d.split_whitespace().collect::<Vec<_>>().join(" "))
    });
    if !reads_back || checked.all().len() != list.all().len() + 1 {
        return Err(refused(format!(
            "{}: the line written doesn't read back as one more category",
            new.id
        )));
    }
    Ok(written)
}

/// Replaces the file at `path`, read as `read`, with `bytes` in one step: written to a new
/// file of a random name next to it (created, never opened if it exists), flushed, and
/// renamed over it, so a stage re-reading it (within a minute, [`Reloading`]) sees the old
/// file or the new one, never half of one. The old file's permissions are kept. Just before
/// the rename the file is read again: changed since `read` (an operator's edit), nothing is
/// replaced ([`std::io::ErrorKind::Other`], saying so). A symbolic link is kept: its target
/// is replaced.
pub fn write_atomically(path: &Path, read: &[u8], bytes: &[u8]) -> std::io::Result<()> {
    use std::hash::{BuildHasher, Hasher};
    use std::io::Write;
    let target = if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        std::fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (temporary, mut file) = {
        let mut tries = 0;
        loop {
            // A random name (the standard library's per-process random hash keys), created
            // only if no file has it.
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
            );
            hasher.write_u32(std::process::id());
            let temporary = dir.join(format!(".{name}.{:016x}.tmp", hasher.finish()));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
            {
                Ok(file) => break (temporary, file),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && tries < 8 => tries += 1,
                Err(err) => return Err(err),
            }
        }
    };
    let written = (|| {
        file.write_all(bytes)?;
        file.set_permissions(std::fs::metadata(&target)?.permissions())?;
        file.sync_all()?;
        if std::fs::read(&target)? != read {
            return Err(std::io::Error::other(format!(
                "{} changed since it was read: nothing replaced; run the command again",
                target.display()
            )));
        }
        std::fs::rename(&temporary, &target)?;
        // The rename itself, on disk.
        std::fs::File::open(dir)?.sync_all()
    })();
    if written.is_err()
        && let Err(err) = std::fs::remove_file(&temporary)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        // Ours (created above): the old file is untouched until the rename.
        tracing::warn!(path = %temporary.display(), %err, "cannot remove the temporary copy");
    }
    written
}

type ListFile = Reloading<Categories, CategoriesError>;

/// The categories as a stage reads them: [`Reloading`] (re-read within a minute, an edit
/// that doesn't load is logged and the last list kept) plus the checks that need the
/// database:
/// - an edit that removes a category still in use is refused the same way;
/// - the list loaded at startup has no older list to fall back on: categories in use that
///   it lacks are logged, and what is filed under them is read as its group's `other`
///   ([`Categories::listed_or_other`]);
/// - a check the database can't answer keeps the last list and is tried again a minute
///   later: it never fails an item.
///
/// Each stage has its own copy (as with `sources.yaml`), so for up to a minute after an
/// edit two stages may hold different lists; and a category can start being used (in
/// another transaction) just after the check that let an edit drop it. Neither leaves a
/// stored id unreadable: a category no longer listed is read as its group's `other`.
pub struct CategoryFile {
    file: ListFile,
    path: PathBuf,
    in_force: Mutex<InForce>,
}

struct InForce {
    list: Arc<Categories>,
    /// Whether the list loaded at startup was checked against what is in use.
    startup_checked: bool,
    /// A newer copy refused for dropping categories in use, and when: checked again a
    /// minute later (the stories using them may have expired by then).
    refused: Option<(Arc<Categories>, DateTime<Utc>)>,
    /// When a check last failed (the database): no check until a minute later.
    failed_at: Option<DateTime<Utc>>,
}

impl CategoryFile {
    /// The first load has no list to fall back on, and no database: it must load. Its
    /// check against what is in use comes with the first [`CategoryFile::get`].
    pub fn load(path: &Path) -> Result<CategoryFile, LoadError<CategoriesError>> {
        let file = ListFile::load(path, Categories::from_bytes)?;
        let list = file.current();
        Ok(CategoryFile {
            file,
            path: path.to_path_buf(),
            in_force: Mutex::new(InForce {
                list,
                startup_checked: false,
                refused: None,
                failed_at: None,
            }),
        })
    }

    /// The list in force now, without checking the file (for stage versions).
    pub fn current(&self) -> Arc<Categories> {
        self.lock().list.clone()
    }

    /// The list in force, after checking the file when a check is due. A new copy that
    /// drops categories still in use is refused (logged), and the last list stays. The
    /// database checks run in a savepoint of `conn`'s transaction, so one that fails
    /// leaves the caller's transaction usable.
    pub async fn get(&self, conn: &mut PgConnection, now: DateTime<Utc>) -> Arc<Categories> {
        let fresh = self.file.get(now);
        let (current, startup) = {
            let in_force = self.lock();
            if in_force.failed_at.is_some_and(|at| now - at < CHECK_EVERY) {
                return in_force.list.clone();
            }
            let startup = !in_force.startup_checked;
            if !startup {
                if Arc::ptr_eq(&fresh, &in_force.list) {
                    return fresh;
                }
                if let Some((refused, at)) = &in_force.refused
                    && Arc::ptr_eq(&fresh, refused)
                    && now - *at < CHECK_EVERY
                {
                    return in_force.list.clone();
                }
            }
            (in_force.list.clone(), startup)
        };
        if startup {
            match used_outside(conn, &current, now).await {
                Ok(missing) => {
                    if !missing.is_empty() {
                        tracing::error!(
                            path = %self.path.display(),
                            missing = missing.join(", "),
                            "the category list lacks categories still in use (no older list to keep): \
                             what is filed under them is read as its group's other"
                        );
                    }
                    self.lock().startup_checked = true;
                }
                Err(err) => return self.check_failed(&err, now),
            }
            if Arc::ptr_eq(&fresh, &current) {
                return current;
            }
        }
        // A new copy: refused when it drops a category in force that something uses.
        let dropped_in_use: Vec<String> = match used_outside(conn, &fresh, now).await {
            Ok(used) => used.into_iter().filter(|id| current.contains(id)).collect(),
            Err(err) => return self.check_failed(&err, now),
        };
        let mut in_force = self.lock();
        if dropped_in_use.is_empty() {
            // Another worker may have taken it meanwhile: the same copy either way.
            in_force.list = fresh.clone();
            in_force.refused = None;
            tracing::info!(path = %self.path.display(), "categories in force: the new list");
            fresh
        } else {
            tracing::error!(
                path = %self.path.display(),
                in_use = dropped_in_use.join(", "),
                "the edit removes categories still in use; keeping the last valid list"
            );
            in_force.refused = Some((fresh, now));
            in_force.list.clone()
        }
    }

    fn check_failed(&self, err: &sqlx::Error, now: DateTime<Utc>) -> Arc<Categories> {
        tracing::error!(
            path = %self.path.display(),
            %err,
            "cannot check the categories in use; keeping the last list, trying again in a minute"
        );
        let mut in_force = self.lock();
        in_force.failed_at = Some(now);
        in_force.list.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, InForce> {
        // Plain data that every write leaves whole: a panic elsewhere left nothing half-done.
        self.in_force.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The categories something uses that `list` doesn't have (old bare ids as their news
/// category): a story live at `now`, a stored understanding, an understand example (a
/// person's answer is used again on replay), an understand rule that can still act (active
/// or shadow), or an open understand question's suggestion. In a savepoint of `conn`'s
/// transaction, rolled back if the query fails.
pub async fn used_outside(
    conn: &mut PgConnection,
    list: &Categories,
    now: DateTime<Utc>,
) -> Result<Vec<String>, sqlx::Error> {
    let listed: Vec<&str> = list.all().iter().map(|c| c.id.as_str()).collect();
    let mut savepoint = sqlx::Connection::begin(&mut *conn).await?;
    let used: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar(
        "WITH used (c) AS (
             SELECT category FROM pipeline.stories WHERE expires_at > $2
             UNION SELECT category FROM pipeline.understandings
             UNION SELECT output->>'category' FROM pipeline.examples WHERE task = 'understand'
             UNION SELECT output->>'category' FROM pipeline.rules
                    WHERE task = 'understand' AND state IN ('active', 'shadow')
             UNION SELECT suggestion->>'category' FROM pipeline.review_queue
                    WHERE task = 'understand' AND answered_at IS NULL AND withdrawn_at IS NULL)
         SELECT c FROM used WHERE c IS NOT NULL AND c <> ALL($1) ORDER BY c",
    )
    .bind(&listed)
    .bind(now)
    .fetch_all(&mut *savepoint)
    .await;
    let used = match used {
        Ok(used) => {
            savepoint.commit().await?;
            used
        }
        Err(err) => {
            savepoint.rollback().await?;
            return Err(err);
        }
    };
    let mut missing: Vec<String> = used
        .iter()
        .map(|id| from_legacy(id))
        .filter(|id| !list.contains(id))
        .collect();
    missing.sort();
    missing.dedup();
    Ok(missing)
}

/// Publishes the list for the read model (`read.categories_v1`): every category of a
/// published group, in the file's order. Rows of categories no longer listed are removed.
pub async fn publish(
    conn: &mut PgConnection,
    categories: &Categories,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let shown: Vec<&Category> = categories.all().iter().filter(|c| c.group.published()).collect();
    let ids: Vec<&str> = shown.iter().map(|c| c.id.as_str()).collect();
    let groups: Vec<&str> = shown.iter().map(|c| c.group.id()).collect();
    let vi: Vec<&str> = shown.iter().map(|c| c.label_vi.as_str()).collect();
    let en: Vec<&str> = shown.iter().map(|c| c.label_en.as_str()).collect();
    let colours: Vec<&str> = shown.iter().map(|c| c.colour.as_str()).collect();
    let by_default: Vec<bool> = shown.iter().map(|c| c.group.shown_by_default()).collect();
    sqlx::query("DELETE FROM pipeline.categories WHERE id <> ALL($1)")
        .bind(&ids)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO pipeline.categories (id, category_group, label_vi, label_en, colour, shown_by_default,
             position, list_hash, published_at)
         SELECT id, g, vi, en, colour, shown, position::integer, $7, $8
           FROM unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::boolean[])
                WITH ORDINALITY AS t (id, g, vi, en, colour, shown, position)
         ON CONFLICT (id) DO UPDATE SET
             category_group = EXCLUDED.category_group, label_vi = EXCLUDED.label_vi,
             label_en = EXCLUDED.label_en, colour = EXCLUDED.colour,
             shown_by_default = EXCLUDED.shown_by_default, position = EXCLUDED.position,
             list_hash = EXCLUDED.list_hash, published_at = EXCLUDED.published_at",
    )
    .bind(&ids)
    .bind(&groups)
    .bind(&vi)
    .bind(&en)
    .bind(&colours)
    .bind(&by_default)
    .bind(&categories.hash)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether the read model holds this list already: every row carries its hash, and there
/// are as many as it has published categories.
pub async fn published(conn: &mut PgConnection, categories: &Categories) -> Result<bool, sqlx::Error> {
    let expected = categories.all().iter().filter(|c| c.group.published()).count();
    let expected = i64::try_from(expected).unwrap_or(i64::MAX);
    sqlx::query_scalar(
        "SELECT count(*) = $2 AND coalesce(bool_and(list_hash = $1), false) FROM pipeline.categories",
    )
    .bind(&categories.hash)
    .bind(expected)
    .fetch_one(conn)
    .await
}
