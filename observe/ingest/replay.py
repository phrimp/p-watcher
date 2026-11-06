"""Replay (ingestion spec, "Replay"; user story 39): re-run parse + adapt over stored
payloads for one source and time range, then go through ingest again.

``observe-replay --source ID --since WHEN [--until WHEN] [--sources PATH]``

- The range is on ``first_seen_at`` (when the version and its payload were stored).
- For each item (source id + external id) only its latest version in the range is
  replayed: older versions' payloads describe content that has already been superseded,
  and replaying them would stack new versions on top of the current one.
- Each payload is replayed with the ``fetched_at`` stored on its row, so an unchanged
  item keeps its fetch time and estimated publication times are computed as before.
- Changed content becomes a new version; the same content is an in-place no-op.
  Envelopes the fixed parser rejects become ingest errors with no run id.
- Items whose payload was already removed by retention are counted as ``skipped``,
  not as errors: there is nothing left to parse.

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
from observe.ingest.registry import Source
from observe.ingest.runner import ingest_raw_items
from observe.ingest.scraper_output import RawItem


@dataclass
class ReplayResult:
    replayed: int = 0  # payloads parsed again
    new: int = 0
    versioned: int = 0
    unchanged: int = 0
    invalid: int = 0
    skipped: int = 0  # items whose payload was already removed


def replay(
    conn: psycopg.Connection,
    source: Source,
    *,
    since: datetime,
    until: datetime | None = None,
) -> ReplayResult:
    if since.tzinfo is None or (until is not None and until.tzinfo is None):
        raise ValueError("replay times must be timezone-aware")
    rows = conn.execute(
        """
        SELECT DISTINCT ON (external_id) payload, fetched_at
          FROM ingest.raw_items
         WHERE source_id = %(source)s
           AND first_seen_at >= %(since)s
           AND (%(until)s::timestamptz IS NULL OR first_seen_at < %(until)s)
         ORDER BY external_id, version DESC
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
        counts = ingest_raw_items(conn, source, items, fetched_at=fetched_at, run_id=None)
        result.replayed += counts.seen
        result.new += counts.new
        result.versioned += counts.versioned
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
    parser.add_argument("--sources", type=Path, default=Path("sources.yaml"), help="path to sources.yaml")
    args = parser.parse_args(argv)

    from dotenv import load_dotenv

    from observe.db import MissingDsnError, connect

    load_dotenv(args.sources.resolve().parent / ".env", override=False)
    try:
        source = registry.get_source(registry.load_sources(args.sources), args.source)
        with connect("ingest", autocommit=True) as conn:
            result = replay(conn, source, since=args.since, until=args.until)
    except (registry.RegistryError, MissingDsnError, psycopg.Error, OSError, ValueError) as exc:
        print(f"observe-replay: {args.source}: {exc}", file=sys.stderr)
        return 1
    print(
        f"observe-replay: {source.id}: replayed={result.replayed} new={result.new}"
        f" versioned={result.versioned} unchanged={result.unchanged} invalid={result.invalid}"
        f" skipped_no_payload={result.skipped}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
