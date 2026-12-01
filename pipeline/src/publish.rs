//! The read model publisher's stage (pipeline spec, "Read model publisher"; slice 2.11):
//! every assembled item's published text, scrubbed, in `pipeline.published_items`
//! (assembled → published). The read views (`read.*_v1`) are built on it, so nothing
//! leaves the pipeline unscrubbed.
//!
//! What an item lets out (decided 2026-11-12: publish only safe text):
//! - its summary (written by the LLM or a reviewer, who are told never to name a private
//!   person), with phone numbers, licence plates and emails masked;
//! - its link title and author label (the page or outlet name) only when its source's
//!   trust is `official` or `outlet` (a community post's own words aren't published, nor
//!   those of a source missing from the registry), masked the same way;
//! - its URL and time.
//!
//! It also publishes the category list (`read.categories_v1`, [`crate::categories::publish`])
//! whenever the list in force isn't the one published yet: with each item, and when its
//! worker has no item (so also when it starts, before any item).
//!
//! It also records the story changes the read model's incremental sync reads: `new` for a
//! story's first published item, `updated` after (also for a replayed item); and for the
//! story an item left (a replay that regrouped it), `updated`, or `removed` when nothing
//! published is left in it.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgConnection;

use crate::normalize::scrub_personal;
use crate::reload::Reloading;
use crate::stage::{Done, Item, Stage, StageError};
use crate::state::State;

/// `publish-2`: a version of a post a newer one stands for (`superseded`) is not published.
pub const PUBLISH_VERSION: &str = "publish-2";

pub struct Publish {
    sources: Reloading<crate::sources::Registry, crate::sources::SourcesError>,
    categories: crate::categories::CategoryFile,
    /// The list hash an idle check last found published, and when: checked again a minute
    /// later (the file's own check pace), or as soon as the list in force changes.
    idle_checked: std::sync::Mutex<Option<(String, DateTime<Utc>)>>,
}

#[derive(Debug, thiserror::Error)]
pub enum PublishSetupError {
    #[error(transparent)]
    Sources(#[from] crate::reload::LoadError<crate::sources::SourcesError>),
    #[error(transparent)]
    Categories(#[from] crate::reload::LoadError<crate::categories::CategoriesError>),
}

/// What an item lets out, scrubbed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub summary: String,
    pub title: Option<String>,
    pub author_label: Option<String>,
}

/// The scrubbing rules on one item's text (see the module docs). Only `official` and
/// `outlet` sources show their titles and names: a `community` source's, or an `unknown`
/// one's (a source missing from the registry), are left out.
pub fn scrub(summary: &str, title: Option<&str>, author_label: Option<&str>, trust: &str) -> Published {
    let known = matches!(trust, "official" | "outlet");
    let shown = |text: Option<&str>| {
        text.filter(|_| known)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(scrub_personal)
    };
    Published {
        summary: scrub_personal(summary),
        title: shown(title),
        author_label: shown(author_label),
    }
}

impl Publish {
    pub fn load(
        sources_yaml: &std::path::Path,
        categories_yaml: &std::path::Path,
    ) -> Result<Publish, PublishSetupError> {
        Ok(Publish {
            sources: Reloading::load(sources_yaml, crate::sources::Registry::from_bytes)?,
            categories: crate::categories::CategoryFile::load(categories_yaml)?,
            idle_checked: std::sync::Mutex::new(None),
        })
    }

    /// Publishes the category list in force unless the read model holds it already, in
    /// `conn`'s transaction. The hash of the list in force.
    async fn publish_categories(
        &self,
        conn: &mut PgConnection,
        now: DateTime<Utc>,
    ) -> Result<String, sqlx::Error> {
        let categories = self.categories.get(conn, now).await;
        if !crate::categories::published(conn, &categories).await? {
            crate::categories::publish(conn, &categories, now).await?;
        }
        Ok(categories.hash.clone())
    }

    fn idle_lock(&self) -> std::sync::MutexGuard<'_, Option<(String, DateTime<Utc>)>> {
        // A plain value, written whole: a panic elsewhere left nothing half-done.
        self.idle_checked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl Stage for Publish {
    fn name(&self) -> &str {
        "publish"
    }

    fn version(&self) -> String {
        PUBLISH_VERSION.to_string()
    }

    /// The category list, published without waiting for an item.
    async fn idle(&self, pool: &sqlx::PgPool, now: DateTime<Utc>) {
        if let Some((hash, at)) = self.idle_lock().as_ref()
            && *hash == self.categories.current().hash
            && now - *at < crate::reload::CHECK_EVERY
        {
            return;
        }
        let published = async {
            let mut tx = pool.begin().await?;
            let hash = self.publish_categories(&mut tx, now).await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(hash)
        }
        .await;
        match published {
            Ok(hash) => *self.idle_lock() = Some((hash, now)),
            // Tried again a minute later (like a success), not on every idle poll.
            Err(err) => {
                tracing::error!(%err, "cannot publish the category list; trying again in a minute");
                *self.idle_lock() = Some((self.categories.current().hash.clone(), now));
            }
        }
    }

    fn input(&self) -> State {
        State::Assembled
    }

    fn outputs(&self) -> &[State] {
        &[State::Published]
    }

    async fn process(&self, conn: &mut PgConnection, item: &Item) -> Result<Done, StageError> {
        type Row = (
            String,
            Option<String>,
            String,
            Option<String>,
            String,
            DateTime<Utc>,
            Option<i64>,
            String,
            Option<String>,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT u.summary, r.title, r.url, r.author_label, r.source_id, coalesce(r.published_at, r.fetched_at),
                    si.story_id, u.category, si.joined_by
               FROM pipeline.understandings u
               JOIN ingest.raw_items r ON r.id = u.raw_item_id
               LEFT JOIN pipeline.story_items si ON si.raw_item_id = u.raw_item_id
              WHERE u.raw_item_id = $1",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((summary, title, url, author_label, source_id, item_time, story_id, category, joined_by)) =
            row
        else {
            return Err(StageError::new("no understanding: replay from understand"));
        };
        // Defence: a group never published (flagged) is never published.
        if !crate::categories::group_of(&crate::categories::from_legacy(&category))
            .is_some_and(crate::categories::Group::published)
        {
            return Err(StageError::new(format!(
                "category {category}: its group is never published"
            )));
        }
        let trust = self.sources.get(item.now).trust(&source_id);
        let mut out = scrub(&summary, title.as_deref(), author_label.as_deref(), trust);
        // Outside news (a listing, something to go to) no link or handle either.
        if crate::categories::group_of(&crate::categories::from_legacy(&category))
            .is_some_and(|g| g != crate::categories::Group::News)
        {
            out.summary = crate::normalize::scrub_listing(&summary);
        }
        // A replay: the item's earlier publication is replaced. Was the story it is in now
        // shown before (this item included)? And did it leave another story?
        let shown_before: bool = match story_id {
            Some(story_id) => {
                sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pipeline.published_items WHERE story_id = $1)",
                )
                .bind(story_id)
                .fetch_one(&mut *conn)
                .await?
            }
            None => false,
        };
        let left: Option<Option<i64>> = sqlx::query_scalar(
            "DELETE FROM pipeline.published_items WHERE raw_item_id = $1 RETURNING story_id",
        )
        .bind(item.raw_item_id)
        .fetch_optional(&mut *conn)
        .await?;
        let change = |story: i64, kind: &'static str| {
            sqlx::query("INSERT INTO pipeline.story_changes (story_id, kind, changed_at) VALUES ($1, $2, $3)")
                .bind(story)
                .bind(kind)
                .bind(item.now)
        };
        if let Some(Some(old)) = left
            && Some(old) != story_id
        {
            let still_shown: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pipeline.published_items WHERE story_id = $1)",
            )
            .bind(old)
            .fetch_one(&mut *conn)
            .await?;
            change(old, if still_shown { "updated" } else { "removed" })
                .execute(&mut *conn)
                .await?;
        }
        // A newer version of its post stands for it: nothing of it is published.
        if joined_by.as_deref() == Some(crate::assemble::SUPERSEDED) {
            return Ok(Done::new(State::Published, PUBLISH_VERSION));
        }
        if let Some(story_id) = story_id {
            change(story_id, if shown_before { "updated" } else { "new" })
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query(
            "INSERT INTO pipeline.published_items (raw_item_id, story_id, source_id, trust, summary, title, url,
                 author_label, item_time, stage_version, published_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(item.raw_item_id)
        .bind(story_id)
        .bind(&source_id)
        .bind(trust)
        .bind(&out.summary)
        .bind(&out.title)
        .bind(&url)
        .bind(&out.author_label)
        .bind(item_time)
        .bind(PUBLISH_VERSION)
        .bind(item.now)
        .execute(&mut *conn)
        .await?;
        self.publish_categories(conn, item.now).await?;
        Ok(Done::new(State::Published, PUBLISH_VERSION))
    }
}
