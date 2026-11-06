"""Replay (ingestion spec, "Replay"; user story 39): re-run parse + adapt over stored
payloads for one source and time range, then go through ingest again.

``observe-replay --source ID --since WHEN [--until WHEN] [--sources PATH]``

- Each item (source id + external id) replays its latest version, if that version's
  ``first_seen_at`` (when it and its payload were stored) is in the range. Older versions'
  payloads describe superseded content: replaying them would put old content on top.
- Each payload is replayed with the ``fetched_at`` stored on its row.
- Changed content becomes a new version. The same content updates the parser-derived
  envelope fields in place (counted ``refreshed`` when one changed, else ``unchanged``)
  and leaves engagement and ``fetched_at`` alone: they come from the latest fetch, the
  payload from the first. An estimated ``published_at`` stays estimated from the first fetch.
  Envelopes the fixed parser rejects become ingest errors with no run id.
- Items whose payload was already removed by retention are counted as ``skipped``,
  not as errors: there is nothing left to parse.
- Replay takes the job runner's per-source lock and refuses (``ReplayLocked``, exit 1)
  while a job for the source runs.

The connection must act as ``ingest_writer`` (autocommit: ingest writes each item in
its own transaction).
"""

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

import psycopg

from observe.ingest import registry
from observe.ingest.locks import default_lock_dir, source_lock
from observe.ingest.registry import Source
from observe.ingest.runner import ingest_raw_items
from observe.ingest.scraper_output import RawItem


class ReplayLocked(RuntimeError):
    """A job for this source is running: replaying now could race it on new items."""


@dataclass
class ReplayResult:
    replayed: int = 0  # payloads parsed again
    new: int = 0
    versioned: int = 0
    refreshed: int = 0  # same content, envelope fields corrected in place
    unchanged: int = 0
    invalid: int = 0
    skipped: int = 0  # items whose payload was already removed


def replay(
    conn: psycopg.Connection,
    source: Source,
    *,
    since: datetime,
    until: datetime | None = None,
    lock_dir: Path | None = None,
) -> ReplayResult:
    """Raises ReplayLocked while a job for the source holds the per-source lock."""
    if since.tzinfo is None or (until is not None and until.tzinfo is None):
        raise ValueError("replay times must be timezone-aware")
    with source_lock(lock_dir if lock_dir is not None else default_lock_dir(), source.id) as held:
        if not held:
            raise ReplayLocked(f"a job for this source is running ({source.id}); try again when it ends")
        return _replay_locked(conn, source, since, until)


def _replay_locked(
    conn: psycopg.Connection, source: Source, since: datetime, until: datetime | None
) -> ReplayResult:
    rows = conn.execute(
        """
        SELECT payload, fetched_at
          FROM (SELECT DISTINCT ON (external_id) payload, fetched_at, first_seen_at
                  FROM ingest.raw_items
                 WHERE source_id = %(source)s
                 ORDER BY external_id, version DESC) AS latest
         WHERE first_seen_at >= %(since)s
           AND (%(until)s::timestamptz IS NULL OR first_seen_at < %(until)s)
        """,
        {"source": source.id, "since": since, "until": until},
    ).fetchall()

    result = ReplayResult()
    by_fetch: dict[datetime, list[RawItem]] = {}
    seen_payloads: set[tuple[datetime, str]] = set()
    for payload, fetched_at in rows:
        if payload is None:
            result.skipped += 1
            continue
        line = json.dumps({"item": payload}, ensure_ascii=False, sort_keys=True)
        # One raw item can yield several records (a post and its comments), each stored
        # with the same payload: parse it once.
        if (fetched_at, line) in seen_payloads:
            continue
        seen_payloads.add((fetched_at, line))
        by_fetch.setdefault(fetched_at, []).append(RawItem(payload, line))

    for fetched_at, items in sorted(by_fetch.items()):
        counts = ingest_raw_items(conn, source, items, fetched_at=fetched_at, run_id=None, replay=True)
        result.replayed += counts.seen
        result.new += counts.new
        result.versioned += counts.versioned
        result.refreshed += counts.refreshed
        result.unchanged += counts.unchanged
        result.invalid += counts.invalid
    return result


def parse_time(text: str) -> datetime:
    """An ISO date or date-time; without a zone it is read as UTC."""
    try:
        moment = datetime.fromisoformat(text)
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"not an ISO date or date-time: {text!r}") from exc
    return moment if moment.tzinfo is not None else moment.replace(tzinfo=timezone.utc)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="observe-replay",
        description="Re-run parse + adapt over a source's stored payloads and ingest the result.",
    )
    parser.add_argument("--source", required=True, help="source id from sources.yaml")
    parser.add_argument("--since", required=True, type=parse_time,
                        help="replay items first seen at or after this time (ISO; UTC if no zone)")
    parser.add_argument("--until", type=parse_time, help="and before this time")
    parser.add_argument("--sources", type=Path, default=registry.default_sources_path(),
                        help=f"path to sources.yaml (default: ${registry.SOURCES_FILE_ENV} when that file exists,"
                             f" else {registry.LIVE_SOURCES})")
    args = parser.parse_args(argv)

    from observe.db import MissingDsnError, connect

    try:
        source = registry.get_source(registry.load_sources(args.sources), args.source)
        with connect("ingest", autocommit=True) as conn:
            result = replay(conn, source, since=args.since, until=args.until)
    except (registry.RegistryError, MissingDsnError, ReplayLocked, psycopg.Error, OSError, ValueError) as exc:
        print(f"observe-replay: {args.source}: {exc}", file=sys.stderr)
        return 1
    print(
        f"observe-replay: {source.id}: replayed={result.replayed} new={result.new}"
        f" versioned={result.versioned} refreshed={result.refreshed}"
        f" unchanged={result.unchanged} invalid={result.invalid}"
        f" skipped_no_payload={result.skipped}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
