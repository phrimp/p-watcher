"""Ingest runner (ingestion spec, "Ingest"): scraper output → inbox rows.

For one source's scraper output: parse each raw item with the platform's parser,
adapt each record into an envelope, validate it against the envelope schema, and
write it to ``ingest.raw_items``:

- new (source_id, external_id) → version 1 (``new``);
- a known item whose title + text hash is new → the next version (``versioned``);
- a known hash → engagement and ``fetched_at`` updated in place (``unchanged``); in
  replay, the parser-derived envelope fields instead (``refreshed`` when one changed,
  else ``unchanged``), since engagement and ``fetched_at`` belong to the latest fetch.

Anything that cannot become a stored envelope (unreadable line, parser or adapter
failure, adapter skip, schema violation, a value the database refuses) is written to
``ingest.ingest_errors`` with the reason and the raw content, and counted as
``invalid``; the other items are still ingested. An error already recorded for the source
is not recorded again when the item is re-read, but it still counts as ``invalid``.

The connection must act as ``ingest_writer``. Each item is written in its own
transaction (a SAVEPOINT if the caller holds one open), so a bad item rolls back alone.
Database failures that are not about the item's values (connection lost, disk full,
missing privilege) are not item errors: they propagate and fail the run.
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any

import psycopg
from psycopg.types.json import Jsonb

from observe.ingest import envelope as envelope_schema
from observe.ingest import platforms, scraper_output
from observe.ingest.platforms import ParseError, Skip
from observe.ingest.registry import Source
from observe.ingest.scraper_output import BadLine, RawItem


# What storing one item can raise because of that item's values: a value Postgres refuses
# (NUL in an id, an impossible date), a broken constraint, text that isn't valid Unicode.
_ITEM_STORE_ERRORS = (psycopg.DataError, psycopg.IntegrityError, UnicodeError)


@dataclass
class IngestResult:
    seen: int = 0  # raw items (lines) in the output, readable or not
    new: int = 0
    versioned: int = 0
    refreshed: int = 0  # replay only: same content, envelope fields corrected
    unchanged: int = 0
    invalid: int = 0
    nothing_to_read: int = 0  # those of ``invalid`` the adapter skipped as nothing to read
    has_cursor: bool = False  # False: keep the stored cursor
    cursor: str | None = None

    @property
    def all_invalid(self) -> bool:
        """Nothing could be stored and something is wrong with what was read."""
        stored = self.new + self.versioned + self.refreshed + self.unchanged
        return stored == 0 and self.invalid > self.nothing_to_read


def ingest_output(
    conn: psycopg.Connection,
    source: Source,
    path: Path,
    *,
    fetched_at: datetime,
    run_id: int | None = None,
) -> IngestResult:
    """Ingest one scraper output file. Raises ScraperOutputError if the file as a
    whole is unreadable; bad lines are ingest errors, not exceptions."""
    output = scraper_output.read(path)
    result = ingest_raw_items(conn, source, output.entries, fetched_at=fetched_at, run_id=run_id)
    result.has_cursor, result.cursor = output.has_cursor, output.cursor
    return result


def ingest_raw_items(
    conn: psycopg.Connection,
    source: Source,
    entries: Iterable[RawItem | BadLine],
    *,
    fetched_at: datetime,
    run_id: int | None = None,
    replay: bool = False,
) -> IngestResult:
    """Ingest raw items; ``replay=True`` for stored payloads parsed again."""
    if fetched_at.tzinfo is None:
        raise ValueError("fetched_at must be timezone-aware")
    platform = platforms.get(source.platform)
    result = IngestResult()
    for entry in entries:
        result.seen += 1
        if isinstance(entry, BadLine):
            _error(conn, result, run_id, source, entry.line, entry.reason)
            continue
        try:
            records = platform.parse(entry.value)
        except ParseError as exc:
            _error(conn, result, run_id, source, entry.line, f"parse: {exc}")
            continue
        except Exception as exc:  # recorded: parsers are pure, so this is about this item
            _error(conn, result, run_id, source, entry.line, f"parse: {type(exc).__name__}: {exc}")
            continue
        for record in records:
            try:
                adapted = platform.adapt(record, source, fetched_at)
            except Exception as exc:  # recorded: adapters are pure, so this is about this item
                _error(conn, result, run_id, source, entry.line, f"adapt: {type(exc).__name__}: {exc}")
                continue
            if isinstance(adapted, Skip):
                result.nothing_to_read += adapted.nothing_to_read
                _error(conn, result, run_id, source, entry.line, f"adapt: {adapted.reason}",
                       any_raw_content=adapted.nothing_to_read)
                continue
            offers = getattr(platform, "offers", None)
            env = {**adapted, "payload": entry.value}
            if offers is not None:
                try:
                    env["context_offers"] = offers(record, source)
                except Exception as exc:  # recorded: offers are pure, so this is about this item
                    _error(conn, result, run_id, source, entry.line, f"offers: {type(exc).__name__}: {exc}")
                    continue
            problems = envelope_schema.validate(env)
            if problems:
                _error(conn, result, run_id, source, entry.line, "envelope: " + "; ".join(problems))
                continue
            try:
                outcome = _store(conn, env, replay=replay)
            except _ITEM_STORE_ERRORS as exc:
                _error(conn, result, run_id, source, entry.line, f"store: {type(exc).__name__}: {exc}")
                continue
            setattr(result, outcome, getattr(result, outcome) + 1)
    return result


def ingest_context(
    conn: psycopg.Connection,
    source_id: str,
    env: dict[str, Any],
    line: str,
    result: IngestResult,
    run_id: int | None,
) -> int | None:
    """Stores one context a resolver found (an envelope with its payload, under its parent
    item: docs/specs/context-requests.md) like any item: validated, versioned, deduplicated.
    Its inbox id, or None when it was recorded as an ingest error."""
    result.seen += 1
    problems = envelope_schema.validate(env)
    if problems:
        _error_for(conn, result, run_id, source_id, line, "envelope: " + "; ".join(problems))
        return None
    try:
        outcome = _store(conn, env, replay=False)
    except _ITEM_STORE_ERRORS as exc:
        _error_for(conn, result, run_id, source_id, line, f"store: {type(exc).__name__}: {exc}")
        return None
    setattr(result, outcome, getattr(result, outcome) + 1)
    row = conn.execute(
        "SELECT id FROM ingest.raw_items WHERE source_id = %s AND external_id = %s"
        " AND content_hash = %s ORDER BY version DESC LIMIT 1",
        (env["source_id"], env["external_id"], envelope_schema.content_hash(env["title"], env["text"])),
    ).fetchone()
    assert row is not None  # stored (or found unchanged) just above
    return row[0]


def record_error(
    conn: psycopg.Connection, result: IngestResult, run_id: int | None, source_id: str, line: str, reason: str
) -> None:
    """Records an item that could not be stored (counted as seen and invalid)."""
    result.seen += 1
    _error_for(conn, result, run_id, source_id, line, reason)


def _store(conn: psycopg.Connection, env: dict[str, Any], *, replay: bool) -> str:
    content_hash = envelope_schema.content_hash(env["title"], env["text"])
    key = (env["source_id"], env["external_id"])
    with conn.transaction():
        versions = conn.execute(
            "SELECT version, content_hash FROM ingest.raw_items"
            " WHERE source_id = %s AND external_id = %s ORDER BY version DESC FOR UPDATE",
            key,
        ).fetchall()
        if any(h == content_hash for _, h in versions):
            if replay:
                return "refreshed" if _refresh(conn, env, content_hash) else "unchanged"
            # Offers follow engagement: a post that gained comments offers them.
            conn.execute(
                "UPDATE ingest.raw_items SET engagement = %s, fetched_at = %s, context_offers = %s"
                " WHERE source_id = %s AND external_id = %s AND content_hash = %s",
                (Jsonb(env["engagement"]), env["fetched_at"], Jsonb(env.get("context_offers", [])),
                 *key, content_hash),
            )
            return "unchanged"
        version = versions[0][0] + 1 if versions else 1
        conn.execute(
            """
            INSERT INTO ingest.raw_items (
                schema_version, source_id, item_kind, external_id, parent_external_id, url,
                title, text, published_at, published_at_estimated, author_label, engagement,
                media_urls, fetched_at, payload, content_hash, version, context_offers
            ) VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s)
            """,
            (
                env["schema_version"], env["source_id"], env["item_kind"], env["external_id"],
                env["parent_external_id"], env["url"], env["title"], env["text"],
                env["published_at"], env["published_at_estimated"], env["author_label"],
                Jsonb(env["engagement"]), env["media_urls"], env["fetched_at"],
                Jsonb(_without_nul(env["payload"])), content_hash, version,
                Jsonb(env.get("context_offers", [])),
            ),
        )
        return "new" if version == 1 else "versioned"


def _refresh(conn: psycopg.Connection, env: dict[str, Any], content_hash: str) -> bool:
    """Set the parser-derived fields of the row with this content; True if one changed.
    Context offers are left alone, like engagement: they follow the latest fetch (a post's
    comment count), and the stored payload is the first one's.
    An estimated time stays the row's own: it was dated by the first fetch, and the
    fetch time replay is given is the latest one."""
    published = (
        "CASE WHEN %(estimated)s::boolean AND published_at_estimated THEN published_at"
        " ELSE %(published_at)s::timestamptz END"
    )
    return conn.execute(
        f"""
        UPDATE ingest.raw_items SET
               schema_version = %(schema_version)s, item_kind = %(item_kind)s,
               parent_external_id = %(parent)s, url = %(url)s, published_at = {published},
               published_at_estimated = %(estimated)s, author_label = %(author)s,
               media_urls = %(media)s
         WHERE source_id = %(source)s AND external_id = %(external_id)s AND content_hash = %(hash)s
           AND (schema_version, item_kind, parent_external_id, url, published_at,
                published_at_estimated, author_label, media_urls)
               IS DISTINCT FROM
               (%(schema_version)s::integer, %(item_kind)s::text, %(parent)s::text, %(url)s::text,
                {published}, %(estimated)s::boolean, %(author)s::text, %(media)s::text[])
        """,
        {
            "schema_version": env["schema_version"], "item_kind": env["item_kind"],
            "parent": env["parent_external_id"], "url": env["url"],
            "published_at": env["published_at"], "estimated": env["published_at_estimated"],
            "author": env["author_label"], "media": env["media_urls"],
            "source": env["source_id"], "external_id": env["external_id"], "hash": content_hash,
        },
    ).rowcount > 0


def _error(
    conn: psycopg.Connection,
    result: IngestResult,
    run_id: int | None,
    source: Source,
    raw_content: str,
    reason: str,
    *,
    any_raw_content: bool = False,
) -> None:
    """Count the item as invalid; record it unless this source already has the identical
    error (re-reads would add one on every run). ``any_raw_content``: the reason alone
    identifies the item, because its raw line changes between reads (engagement counts)."""
    _error_for(conn, result, run_id, source.id, raw_content, reason, any_raw_content=any_raw_content)


def _error_for(
    conn: psycopg.Connection,
    result: IngestResult,
    run_id: int | None,
    source_id: str,
    raw_content: str,
    reason: str,
    *,
    any_raw_content: bool = False,
) -> None:
    result.invalid += 1
    conn.execute(
        """
        INSERT INTO ingest.ingest_errors (run_id, source_id, raw_content, reason)
        SELECT %(run)s::bigint, %(source)s::text, %(raw)s::text, %(reason)s::text
         WHERE NOT EXISTS (
               SELECT 1 FROM ingest.ingest_errors
                WHERE source_id = %(source)s
                  AND md5(reason) = md5(%(reason)s::text) AND reason = %(reason)s
                  AND (%(any_raw)s::boolean OR raw_content = %(raw)s))
        """,
        {
            "run": run_id, "source": source_id, "raw": _storable(raw_content),
            "reason": _storable(reason), "any_raw": any_raw_content,
        },
    )


def _without_nul(value: Any) -> Any:
    """A raw item without NUL characters, which jsonb cannot hold (otherwise verbatim)."""
    if isinstance(value, str):
        return value.replace("\x00", "")
    if isinstance(value, list):
        return [_without_nul(v) for v in value]
    if isinstance(value, dict):
        return {_without_nul(k): _without_nul(v) for k, v in value.items()}
    return value


def _storable(text: str) -> str:
    """Text Postgres accepts: the record of a bad item must not fail on the bad item."""
    return text.replace("\x00", "").encode("utf-8", "replace").decode("utf-8")

