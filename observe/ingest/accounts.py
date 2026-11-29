"""Account pool (ingestion spec, "Account pool"): shared platform login accounts.

- ``lease(conn, platform, source_id, now=, duration=)`` claims one usable account for
  one job, or returns None ("none available": the job ends ``skipped_no_account``).
- ``report(conn, lease, outcome, requests_used, now=)`` releases the lease and updates
  the account's budget and health.

Rules:
- Usable: not ``dead``; ``cooling`` only once ``cooling_until`` has passed; requests in
  its hour window below ``hourly_budget``; no open, unexpired lease. Among usable
  accounts the least used in the current window goes first.
- Budget: a fixed one-hour window starting at the first reported request after the
  previous window ended. ``Lease.request_budget`` is what is left in the window; the
  job hands it to the scraper.
- Fallback budget: an account may carry a lower ``fallback_hourly_budget`` (typically
  the budget it had before it was raised). Until ``fallback_until`` the fallback is its
  budget instead of ``hourly_budget``.
- Outcomes: ``ok`` → active, errors reset; ``expired`` → ``dead`` until an operator
  refreshes the cookies (re-registers, ``observe-register-account``); ``rate_limited``
  (Facebook warned: rate limit, block, checkpoint) → with a fallback budget and not on it
  yet, the account stays active on the fallback budget for ``FALLBACK_PERIOD``; otherwise
  (no fallback, or warned again while on it) it cools for ``RATE_LIMIT_COOLDOWN`` and,
  with a fallback, comes back on it for another ``FALLBACK_PERIOD``; ``error`` → after
  ``ERRORS_BEFORE_COOLDOWN`` in a row, cools for ``ERROR_COOLDOWN``.
- Concurrency: candidates are claimed with ``FOR UPDATE SKIP LOCKED``, and the open
  lease is re-checked after the row lock is held, so two jobs never hold the same
  account (the unique index on open leases is the last guard).

Credentials stay on disk; the table holds only the path (``credential_ref``).
The connection must be in autocommit mode and act as ``ingest_writer``. Times come
from the caller's clock, never from the database's ``now()``.
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime, timedelta
from pathlib import Path

import psycopg

OUTCOMES = ("ok", "expired", "rate_limited", "error")
HOUR = timedelta(hours=1)
RATE_LIMIT_COOLDOWN = timedelta(hours=1)
FALLBACK_PERIOD = timedelta(hours=1)
ERROR_COOLDOWN = timedelta(minutes=30)
ERRORS_BEFORE_COOLDOWN = 3


class CredentialPathError(ValueError):
    """A credential_ref is not an absolute path. Cron runs jobs with cwd = $HOME, so a
    relative one would not resolve to the file the operator meant."""


def _absolute_credential_path(platform: str, label: str, credential_ref: str) -> Path:
    path = Path(credential_ref)
    if not path.is_absolute():
        raise CredentialPathError(
            f"account {platform}/{label}: credential path {credential_ref!r} must be absolute"
        )
    return path


@dataclass(frozen=True)
class Lease:
    id: int
    account_id: int
    credential_path: Path
    expires_at: datetime
    request_budget: int  # requests left in the account's current hour window


def register(
    conn: psycopg.Connection,
    platform: str,
    label: str,
    credential_ref: str,
    hourly_budget: int,
    fallback_hourly_budget: int | None = None,
) -> int:
    """Add an account, or refresh an existing one (same platform + label): new
    credential path, budget and fallback budget, state back to ``active`` and off the
    fallback. Returns the account id. Raises CredentialPathError unless ``credential_ref``
    is absolute, ValueError unless the fallback budget is positive and below the budget."""
    _absolute_credential_path(platform, label, credential_ref)
    if fallback_hourly_budget is not None and not 0 < fallback_hourly_budget < hourly_budget:
        raise ValueError(
            f"account {platform}/{label}: fallback budget {fallback_hourly_budget} must be"
            f" positive and below the hourly budget {hourly_budget}"
        )
    row = conn.execute(
        """
        INSERT INTO ingest.accounts (platform, label, credential_ref, hourly_budget,
                                     fallback_hourly_budget)
        VALUES (%s, %s, %s, %s, %s)
        ON CONFLICT (platform, label) DO UPDATE SET
            credential_ref = EXCLUDED.credential_ref,
            hourly_budget = EXCLUDED.hourly_budget,
            fallback_hourly_budget = EXCLUDED.fallback_hourly_budget, fallback_until = NULL,
            state = 'active', cooling_until = NULL, consecutive_errors = 0, last_error = NULL
        RETURNING id
        """,
        (platform, label, credential_ref, hourly_budget, fallback_hourly_budget),
    ).fetchone()
    assert row is not None  # INSERT ... RETURNING always returns the row
    return row[0]


def lease(
    conn: psycopg.Connection,
    platform: str,
    source_id: str,
    *,
    now: datetime,
    duration: timedelta,
) -> Lease | None:
    _require_autocommit(conn)
    if duration <= timedelta(0):
        raise ValueError("lease duration must be positive")
    window_open_after = now - HOUR
    skipped: list[int] = []
    while True:
        with conn.transaction():
            row = conn.execute(
                """
                SELECT a.id, a.credential_ref,
                       CASE WHEN a.fallback_until > %(now)s THEN a.fallback_hourly_budget
                            ELSE a.hourly_budget END AS budget,
                       a.state,
                       CASE WHEN a.hour_window_start IS NULL OR a.hour_window_start <= %(window)s
                            THEN 0 ELSE a.requests_this_hour END AS used
                  FROM ingest.accounts a
                 WHERE a.platform = %(platform)s
                   AND a.state <> 'dead'
                   AND (a.state = 'active' OR a.cooling_until <= %(now)s)
                   AND (a.hour_window_start IS NULL OR a.hour_window_start <= %(window)s
                        OR a.requests_this_hour < CASE WHEN a.fallback_until > %(now)s
                                                       THEN a.fallback_hourly_budget
                                                       ELSE a.hourly_budget END)
                   AND NOT (a.id = ANY(%(skipped)s))
                   AND NOT EXISTS (SELECT 1 FROM ingest.account_leases l
                                    WHERE l.account_id = a.id AND l.released_at IS NULL
                                      AND l.expires_at > %(now)s)
                 ORDER BY used, a.last_ok_at NULLS FIRST, a.id
                 LIMIT 1
                 FOR UPDATE OF a SKIP LOCKED
                """,
                {"platform": platform, "now": now, "window": window_open_after, "skipped": skipped},
            ).fetchone()
            if row is None:
                return None
            account_id, credential_ref, budget, account_state, used = row
            credential_path = _absolute_credential_path(platform, str(account_id), credential_ref)
            # The candidate query's snapshot predates the row lock: a job that leased
            # this account and committed in between is only visible to a new statement.
            open_lease = conn.execute(
                "SELECT id, expires_at FROM ingest.account_leases"
                " WHERE account_id = %s AND released_at IS NULL",
                (account_id,),
            ).fetchone()
            if open_lease is not None and open_lease[1] > now:
                skipped.append(account_id)
                continue
            if open_lease is not None:
                # A job that died without reporting; its lease has run out.
                conn.execute(
                    "UPDATE ingest.account_leases SET released_at = greatest(leased_at, %s)"
                    " WHERE id = %s",
                    (now, open_lease[0]),
                )
            if account_state == "cooling":
                conn.execute(
                    "UPDATE ingest.accounts SET state = 'active', cooling_until = NULL WHERE id = %s",
                    (account_id,),
                )
            expires_at = now + duration
            lease_row = conn.execute(
                "INSERT INTO ingest.account_leases (account_id, source_id, leased_at, expires_at)"
                " VALUES (%s, %s, %s, %s) RETURNING id",
                (account_id, source_id, now, expires_at),
            ).fetchone()
            assert lease_row is not None  # INSERT ... RETURNING always returns the row
            return Lease(
                id=lease_row[0],
                account_id=account_id,
                credential_path=credential_path,
                expires_at=expires_at,
                request_budget=budget - used,
            )


def worth_waiting_for(conn: psycopg.Connection, platform: str, *, now: datetime) -> bool:
    """Whether one of the platform's accounts would be usable but for another job: held by
    an open lease, or locked by a job taking one right now (a plain read sees the row
    without waiting for the lock). Not when every account is dead, still cooling or out of
    budget: waiting a few minutes doesn't change those. A job that found no account waits
    only while this holds, instead of skipping a run the account has budget for."""
    row = conn.execute(
        """
        SELECT EXISTS (
            SELECT 1 FROM ingest.accounts a
             WHERE a.platform = %(platform)s
               AND a.state <> 'dead'
               AND (a.state = 'active' OR a.cooling_until <= %(now)s)
               AND (a.hour_window_start IS NULL OR a.hour_window_start <= %(window)s
                    OR a.requests_this_hour < CASE WHEN a.fallback_until > %(now)s
                                                   THEN a.fallback_hourly_budget
                                                   ELSE a.hourly_budget END))
        """,
        {"platform": platform, "now": now, "window": now - HOUR},
    ).fetchone()
    assert row is not None  # SELECT EXISTS always returns a row
    return row[0]


def unavailable_reason(conn: psycopg.Connection, platform: str, *, now: datetime) -> str:
    """Why ``lease`` found nothing in this pool, for the record of a skipped attempt: "no account
    registered", or each account's reason, distinct ones joined ("cooling until …", "out of
    budget", "dead", "in use")."""
    rows = conn.execute(
        """
        SELECT a.state, a.cooling_until,
               a.hour_window_start IS NOT NULL AND a.hour_window_start > %(window)s
                   AND a.requests_this_hour >= CASE WHEN a.fallback_until > %(now)s
                                                    THEN a.fallback_hourly_budget
                                                    ELSE a.hourly_budget END,
               EXISTS (SELECT 1 FROM ingest.account_leases l
                        WHERE l.account_id = a.id AND l.released_at IS NULL AND l.expires_at > %(now)s)
          FROM ingest.accounts a WHERE a.platform = %(platform)s ORDER BY a.id
        """,
        {"platform": platform, "now": now, "window": now - HOUR},
    ).fetchall()
    if not rows:
        return "no account registered"
    reasons: list[str] = []
    for state, cooling_until, spent, leased in rows:
        if state == "dead":
            reason = "dead"
        elif state == "cooling" and cooling_until is not None and cooling_until > now:
            reason = f"cooling until {cooling_until.isoformat()}"
        elif spent:
            reason = "out of budget"
        elif leased:
            reason = "in use"
        else:
            reason = "taken by another job"
        if reason not in reasons:
            reasons.append(reason)
    return ", ".join(reasons)


def report(
    conn: psycopg.Connection,
    held: Lease,
    outcome: str,
    requests_used: int,
    *,
    now: datetime,
    error: str | None = None,
) -> None:
    """Release the lease and record the run's outcome against the account."""
    _require_autocommit(conn)
    if outcome not in OUTCOMES:
        raise ValueError(f"unknown account outcome {outcome!r}; expected one of {OUTCOMES}")
    if requests_used < 0:
        raise ValueError("requests_used must not be negative")
    with conn.transaction():
        row = conn.execute(
            "SELECT hour_window_start, requests_this_hour, consecutive_errors,"
            " fallback_hourly_budget, fallback_until"
            " FROM ingest.accounts WHERE id = %s FOR UPDATE",
            (held.account_id,),
        ).fetchone()
        if row is None:
            raise LookupError(f"account {held.account_id} no longer exists")
        window_start, requests, errors, fallback_budget, fallback_until = row
        if requests_used:
            if window_start is None or window_start <= now - HOUR:
                window_start, requests = now, requests_used
            else:
                requests += requests_used
        conn.execute(
            "UPDATE ingest.accounts SET hour_window_start = %s, requests_this_hour = %s WHERE id = %s",
            (window_start, requests, held.account_id),
        )

        if outcome == "ok":
            conn.execute(
                "UPDATE ingest.accounts SET state = 'active', cooling_until = NULL,"
                " last_ok_at = %s, last_error = NULL, consecutive_errors = 0 WHERE id = %s",
                (now, held.account_id),
            )
        elif outcome == "expired":
            conn.execute(
                "UPDATE ingest.accounts SET state = 'dead', cooling_until = NULL, last_error = %s"
                " WHERE id = %s",
                (error or "session expired", held.account_id),
            )
        elif outcome == "rate_limited":
            warning = error or "rate limited or blocked"
            on_fallback = fallback_until is not None and fallback_until > now
            if fallback_budget is not None and not on_fallback:
                # Slow down instead of stopping; back to the normal budget after the period.
                conn.execute(
                    "UPDATE ingest.accounts SET state = 'active', cooling_until = NULL,"
                    " fallback_until = %s, last_error = %s WHERE id = %s",
                    (now + FALLBACK_PERIOD, warning, held.account_id),
                )
            else:
                cooling_until = now + RATE_LIMIT_COOLDOWN
                conn.execute(
                    "UPDATE ingest.accounts SET state = 'cooling', cooling_until = %s,"
                    " fallback_until = CASE WHEN fallback_hourly_budget IS NULL THEN NULL"
                    " ELSE %s END, last_error = %s WHERE id = %s",
                    (cooling_until, cooling_until + FALLBACK_PERIOD, warning, held.account_id),
                )
        else:
            errors += 1
            if errors >= ERRORS_BEFORE_COOLDOWN:
                conn.execute(
                    "UPDATE ingest.accounts SET state = 'cooling', cooling_until = %s,"
                    " consecutive_errors = 0, last_error = %s WHERE id = %s",
                    (now + ERROR_COOLDOWN, error or "error", held.account_id),
                )
            else:
                conn.execute(
                    "UPDATE ingest.accounts SET consecutive_errors = %s, last_error = %s WHERE id = %s",
                    (errors, error or "error", held.account_id),
                )

        conn.execute(
            "UPDATE ingest.account_leases SET released_at = greatest(leased_at, %s)"
            " WHERE id = %s AND released_at IS NULL",
            (now, held.id),
        )


def _require_autocommit(conn: psycopg.Connection) -> None:
    # Row locks must end with each short transaction, not with some outer one.
    if not conn.autocommit:
        raise ValueError("the account pool needs a connection in autocommit mode")
