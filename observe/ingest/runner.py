"""Ingest runner (ingestion spec, "Ingest"): scraper output → inbox rows.

For one source's scraper output: parse each raw item with the platform's parser,
adapt each record into an envelope, validate it against the envelope schema, and
write it to ``ingest.raw_items``:

- new (source_id, external_id) → version 1 (``new``);
- a known item whose title + text hash is new → the next version (``versioned``);
- a known hash → engagement and ``fetched_at`` updated in place (``unchanged``).

Anything that cannot become a valid envelope (unreadable line, parse error, adapter
skip, schema violation) is written to ``ingest.ingest_errors`` with the reason and
the raw content, and counted as ``invalid``; the other items are still ingested.

The connection must act as ``ingest_writer``. Each item is written in its own
transaction, so a database error stops the run without losing earlier items.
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


@dataclass
class IngestResult:
    seen: int = 0  # raw items (lines) in the output, readable or not
    new: int = 0
    versioned: int = 0
    unchanged: int = 0
    invalid: int = 0
    has_cursor: bool = False  # False: keep the stored cursor
    cursor: str | None = None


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
) -> IngestResult:
    """Ingest raw items (also the entry point for replay over stored payloads)."""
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
        for record in records:
            adapted = platform.adapt(record, source, fetched_at)
            if isinstance(adapted, Skip):
                _error(conn, result, run_id, source, entry.line, f"adapt: {adapted.reason}")
                continue
            env = {**adapted, "payload": entry.value}
            problems = envelope_schema.validate(env)
            if problems:
                _error(conn, result, run_id, source, entry.line, "envelope: " + "; ".join(problems))
                continue
            outcome = _store(conn, env)
            setattr(result, outcome, getattr(result, outcome) + 1)
    return result


def _store(conn: psycopg.Connection, env: dict[str, Any]) -> str:
    content_hash = envelope_schema.content_hash(env["title"], env["text"])
    key = (env["source_id"], env["external_id"])
    with conn.transaction():
        versions = conn.execute(
            "SELECT version, content_hash FROM ingest.raw_items"
            " WHERE source_id = %s AND external_id = %s ORDER BY version DESC FOR UPDATE",
            key,
        ).fetchall()
        if any(h == content_hash for _, h in versions):
            conn.execute(
                "UPDATE ingest.raw_items SET engagement = %s, fetched_at = %s"
                " WHERE source_id = %s AND external_id = %s AND content_hash = %s",
                (Jsonb(env["engagement"]), env["fetched_at"], *key, content_hash),
            )
            return "unchanged"
        version = versions[0][0] + 1 if versions else 1
        conn.execute(
            """
            INSERT INTO ingest.raw_items (
                schema_version, source_id, item_kind, external_id, parent_external_id, url,
                title, text, published_at, published_at_estimated, author_label, engagement,
                media_urls, fetched_at, payload, content_hash, version
            ) VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s)
            """,
            (
                env["schema_version"], env["source_id"], env["item_kind"], env["external_id"],
                env["parent_external_id"], env["url"], env["title"], env["text"],
                env["published_at"], env["published_at_estimated"], env["author_label"],
                Jsonb(env["engagement"]), env["media_urls"], env["fetched_at"],
                Jsonb(env["payload"]), content_hash, version,
            ),
        )
        return "new" if version == 1 else "versioned"


def _error(
    conn: psycopg.Connection,
    result: IngestResult,
    run_id: int | None,
    source: Source,
    raw_content: str,
    reason: str,
) -> None:
    result.invalid += 1
    conn.execute(
        "INSERT INTO ingest.ingest_errors (run_id, source_id, raw_content, reason)"
        " VALUES (%s, %s, %s, %s)",
        (run_id, source.id, raw_content, reason),
    )

