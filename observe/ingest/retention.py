"""Payload retention (ingestion spec, Schema "raw_items"; user story 40).

``observe-retention`` removes (sets to NULL) the raw ``payload`` of inbox rows stored
more than ``PAYLOAD_RETENTION`` (30 days) ago, keeping the envelope. A payload's age is
its row's ``first_seen_at``: an in-place engagement update never rewrites the payload.
Meant to run once a day from cron (cron sync writes that line into its managed block).

Rows are updated in batches, each in its own transaction, so a large backlog never
holds one long lock. The connection must act as ``ingest_writer``, in autocommit mode.
"""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from datetime import datetime, timedelta, timezone
from pathlib import Path

import psycopg

PAYLOAD_RETENTION = timedelta(days=30)
BATCH_SIZE = 5000


def remove_old_payloads(
    conn: psycopg.Connection, *, now: datetime, batch_size: int = BATCH_SIZE
) -> int:
    """Null payloads stored before ``now - PAYLOAD_RETENTION``; returns how many."""
    if now.tzinfo is None:
        raise ValueError("now must be timezone-aware")
    if not conn.autocommit:
        raise ValueError("remove_old_payloads needs a connection in autocommit mode")
    cutoff = now - PAYLOAD_RETENTION
    removed = 0
    while True:
        with conn.transaction():
            cur = conn.execute(
                """
                UPDATE ingest.raw_items SET payload = NULL
                 WHERE id IN (SELECT id FROM ingest.raw_items
                               WHERE payload IS NOT NULL AND first_seen_at < %s
                               ORDER BY first_seen_at LIMIT %s
                               FOR UPDATE SKIP LOCKED)
                """,
                (cutoff, batch_size),
            )
        removed += cur.rowcount
        if cur.rowcount < batch_size:
            return removed


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="observe-retention",
        description="Remove raw payloads older than 30 days from the inbox (envelopes are kept).",
    )
    parser.add_argument("--sources", type=Path, default=Path("sources.yaml"),
                        help="path to sources.yaml (its folder holds the .env)")
    args = parser.parse_args(argv)

    from dotenv import load_dotenv

    from observe.db import MissingDsnError, connect

    load_dotenv(args.sources.resolve().parent / ".env", override=False)
    try:
        with connect("ingest", autocommit=True) as conn:
            removed = remove_old_payloads(conn, now=datetime.now(timezone.utc))
    except (MissingDsnError, psycopg.Error, OSError) as exc:
        print(f"observe-retention: {exc}", file=sys.stderr)
        return 1
    print(f"observe-retention: removed {removed} payloads older than {PAYLOAD_RETENTION.days} days")
    return 0


if __name__ == "__main__":
    sys.exit(main())
