"""Alerts (ingestion spec, "Status"; user story 26).

Two conditions raise an alert:
- ``source_failing``: a source has ``FAILURES_BEFORE_ALERT`` (3) or more failed runs in
  a row (``source_state.consecutive_failures``);
- ``account_dead``: an account's session expired (``accounts.state = 'dead'``).

``check(conn, now=)`` compares the conditions with the open rows of ``ingest.alerts``:
a condition without an open alert raises one (returned, so the caller logs it once);
an open alert whose condition has ended (a successful run, a re-registered account)
is cleared. The job runner calls it after every run and the status command calls it
too, so an alert is logged by whichever sees it first and never repeated while it
stays open. ``log_line(alert)`` is the structured (JSON) log line.

The connection must act as ``ingest_writer``, in autocommit mode.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from datetime import datetime, timezone

import psycopg

FAILURES_BEFORE_ALERT = 3


@dataclass(frozen=True)
class Alert:
    kind: str
    subject: str
    raised_at: datetime
    detail: str


def check(conn: psycopg.Connection, *, now: datetime) -> list[Alert]:
    """Raise alerts for new conditions, clear ended ones; return the newly raised."""
    if now.tzinfo is None:
        raise ValueError("now must be timezone-aware")
    if not conn.autocommit:
        raise ValueError("alerts.check needs a connection in autocommit mode")
    raised: list[Alert] = []
    with conn.transaction():
        current = _conditions(conn)
        for (kind, subject), detail in current.items():
            row = conn.execute(
                """
                INSERT INTO ingest.alerts (kind, subject, raised_at, detail)
                VALUES (%s, %s, %s, %s)
                ON CONFLICT (kind, subject) WHERE cleared_at IS NULL DO NOTHING
                RETURNING raised_at
                """,
                (kind, subject, now, detail),
            ).fetchone()
            if row is not None:
                raised.append(Alert(kind, subject, row[0], detail))
        for alert in open_alerts(conn):
            if (alert.kind, alert.subject) not in current:
                conn.execute(
                    "UPDATE ingest.alerts SET cleared_at = greatest(raised_at, %s)"
                    " WHERE kind = %s AND subject = %s AND cleared_at IS NULL",
                    (now, alert.kind, alert.subject),
                )
    return raised


def open_alerts(conn: psycopg.Connection) -> list[Alert]:
    rows = conn.execute(
        "SELECT kind, subject, raised_at, detail FROM ingest.alerts"
        " WHERE cleared_at IS NULL ORDER BY raised_at, id"
    ).fetchall()
    return [Alert(*row) for row in rows]


def log_line(alert: Alert) -> str:
    return json.dumps(
        {
            "alert": alert.kind,
            "subject": alert.subject,
            "raised_at": alert.raised_at.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "detail": alert.detail,
        },
        ensure_ascii=False,
    )


def _conditions(conn: psycopg.Connection) -> dict[tuple[str, str], str]:
    current: dict[tuple[str, str], str] = {}
    sources = conn.execute(
        """
        SELECT s.source_id, s.consecutive_failures,
               (SELECT r.error FROM ingest.fetch_runs r
                 WHERE r.source_id = s.source_id AND r.outcome IN ('failed', 'partial')
                 ORDER BY r.started_at DESC, r.id DESC LIMIT 1)
          FROM ingest.source_state s
         WHERE s.consecutive_failures >= %s
        """,
        (FAILURES_BEFORE_ALERT,),
    ).fetchall()
    for source_id, failures, last_error in sources:
        current[("source_failing", source_id)] = (
            f"{failures} failed runs in a row; last error: {last_error or 'unknown'}"
        )
    dead = conn.execute(
        "SELECT id, platform, label, last_error FROM ingest.accounts WHERE state = 'dead'"
    ).fetchall()
    for account_id, platform, label, last_error in dead:
        current[("account_dead", f"{platform}/{label}")] = (
            f"account {account_id} is dead (refresh its cookies and re-register it);"
            f" last error: {last_error or 'unknown'}"
        )
    return current
