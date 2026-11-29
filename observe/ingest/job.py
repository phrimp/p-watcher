"""Job runner (ingestion spec, "Job runner"): the only thing cron calls.

``observe-job [--sources PATH] [--force] [-v] <source_id>`` runs one source once:

1. read its config from sources.yaml (cron lines pass cron sync's accepted copy);
2. take the per-source file lock (held → ``skipped_locked`` run);
3. check it is due (not due → exit, no record; ``--force`` skips this check);
4. lease an account if the platform needs one, from its spec's pool. While another job holds
   or is taking one of that pool's accounts, wait for it (polling every ``LEASE_POLL_SECONDS``)
   for up to ``lease_wait`` (the CLI uses ``LEASE_WAIT``): sources due on the same tick share
   one account in turn. None after that, or none usable even when free (dead, cooling, out of
   budget): with a fallback pool (``ScraperSpec.fallback_pool``,
   docs/specs/facebook-anonymous.md) go to attempt 2 on it, else (or none there either) →
   ``skipped_no_account`` run;
5. run the scraper with a timeout (scraper contract below);
6. ingest its output file (``observe.ingest.runner.ingest_output``);
7. report the account outcome to the pool. When attempt 1 exits 3 and the spec has a fallback
   pool, lease from it (step 4) and run steps 5 to 7 again from the stored cursor; each
   attempt is recorded in ``ingest.fetch_attempts``, and the run gets the last attempt's
   outcome with the items and requests of both;
8. update source state: next due time, failure counter, cursor;
9. finish the fetch run;
10. check alerts (``observe.ingest.alerts``): newly raised ones are logged once.

Scraper contract (spec "Scraper contract"): the scraper is invoked as
``<command> --ref REF --output PATH [--cursor CURSOR] [--credentials PATH]`` with no
``DATABASE_*`` variables in its environment. Exit codes: 0 ok, 2 session expired,
3 rate limited or blocked, 4 source unavailable, anything else error. A scraper that
leases an account also gets ``OBSERVE_REQUEST_BUDGET`` (requests left in the account's
hour window) and should write the number of requests it made to the file named by
``OBSERVE_REQUESTS_FILE``; when it doesn't, the whole budget it was given is counted.

Outcomes: exit 0 with a readable output file → ``ok``. Anything else (non-zero exit,
timeout, unreadable output file) → ``partial`` when items were ingested anyway, else
``failed``. A run where every item read was invalid is ``failed`` whatever the exit code
(posts the platform marks as nothing-to-read, like photo-only ones, don't count). Only
``ok`` counts as a success; every other run increments the source's consecutive failures
and adds backoff to its next due time. A ``failed`` run keeps the stored cursor.

Next due times count from the start of the job's minute, since ticks are minute-aligned.

Times come from the injected clock (tests use a fake one), never the database's now().
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path

import psycopg

from observe.ingest import accounts, alerts, refusals, registry
from observe.ingest.locks import default_lock_dir, source_lock
from observe.ingest.registry import Source
from observe.ingest.runner import IngestResult, ingest_output
from observe.ingest.scraper_output import ScraperOutputError

EXIT_OK = 0
EXIT_SESSION_EXPIRED = 2
EXIT_RATE_LIMITED = 3
EXIT_SOURCE_UNAVAILABLE = 4

EXIT_REASONS = {
    EXIT_SESSION_EXPIRED: "session expired",
    EXIT_RATE_LIMITED: "rate limited or blocked",
    EXIT_SOURCE_UNAVAILABLE: "source unavailable",
}
# Exit code → what the account pool hears. A source that is unavailable is not the
# account's fault; an unknown error or a timeout counts towards a cool-down.
ACCOUNT_OUTCOMES = {
    EXIT_OK: "ok",
    EXIT_SESSION_EXPIRED: "expired",
    EXIT_RATE_LIMITED: "rate_limited",
    EXIT_SOURCE_UNAVAILABLE: "ok",
}

# Failure backoff added to the effective interval: 5 min, 10, 20, ... up to 6 hours.
BACKOFF_BASE = timedelta(minutes=5)
BACKOFF_MAX = timedelta(hours=6)
# A lease outlives the scraper's timeout by this much, for ingest and bookkeeping.
LEASE_MARGIN = timedelta(minutes=2)
# A Facebook page run takes about 30 s, and ticks are 5 minutes apart: a few sources due
# together get the account in turn. The wait applies to each attempt's pool, so a job with a
# fallback pool may wait up to twice this, into the next tick; the per-source lock then ends
# that tick's job for the source as skipped_locked.
LEASE_WAIT = timedelta(minutes=3)
LEASE_POLL_SECONDS = 5.0
# After the timeout the scraper's process group gets SIGTERM, then SIGKILL after this.
KILL_GRACE_SECONDS = 5.0
STDERR_TAIL_CHARS = 2000
# A stderr line starting with this is printed by the job even when the run is ok.
SCRAPER_WARNING = "observe-warning:"


@dataclass(frozen=True)
class ScraperSpec:
    command: tuple[str, ...]
    needs_account: bool = False
    timeout_seconds: float = 300.0
    # With needs_account: the pool (accounts' platform) it leases from; None: the source's own
    # platform. Several platforms can share one pool (every Threads platform leases the one
    # egress identity, "threads"). Resolvers name theirs as account_platform, None meaning none.
    account_pool: str | None = None
    # With needs_account: the pool attempt 2 leases from when attempt 1 exits 3 (refused or
    # blocked) or its pool has nothing available (docs/specs/facebook-anonymous.md). None: one
    # attempt only.
    fallback_pool: str | None = None

    def pool(self, source: Source) -> str:
        return self.account_pool or source.platform

    def pools(self, source: Source) -> list[str | None]:
        """The pool of each attempt, in order; [None] for a scraper without an account."""
        if not self.needs_account:
            return [None]
        return [self.pool(source)] + ([self.fallback_pool] if self.fallback_pool else [])


# Scraper program per platform. facebook_group and web come with ticket 1.7.
SCRAPERS: dict[str, ScraperSpec] = {
    "rss": ScraperSpec(
        command=(sys.executable, "-m", "observe.ingest.scrapers.rss"),
        needs_account=False,
        timeout_seconds=120.0,
    ),
    # Logged out first, on the egress identity every anonymous Facebook read shares; an account
    # only when Facebook refuses that read (exit 3) or the egress is unavailable
    # (docs/specs/facebook-anonymous.md). The leased file decides the scraper's mode.
    "facebook_page": ScraperSpec(
        command=(sys.executable, "-m", "observe.ingest.scrapers.facebook_page"),
        needs_account=True,
        timeout_seconds=300.0,
        account_pool="facebook_anon",
        fallback_pool="facebook_page",
    ),
    # Read logged out. The "account" is the egress identity (docs/research/threads-integration.md
    # B.4): one pool account every Threads source leases, so they share one hourly budget for
    # the address and a block pauses all of them. One request has a 30 s timeout and none is
    # retried; a run makes 1 or 2.
    "threads_user": ScraperSpec(
        command=(sys.executable, "-m", "observe.ingest.scrapers.threads", "--mode", "user"),
        needs_account=True,
        timeout_seconds=120.0,
        account_pool="threads",
    ),
    # Discovery (docs/specs/threads.md): one request per query or tag, at most the lease's
    # budget; 30 s each, spaced.
    "threads_search": ScraperSpec(
        command=(sys.executable, "-m", "observe.ingest.scrapers.threads", "--mode", "search"),
        needs_account=True,
        timeout_seconds=600.0,
        account_pool="threads",
    ),
    "threads_trending": ScraperSpec(
        command=(sys.executable, "-m", "observe.ingest.scrapers.threads", "--mode", "trending"),
        needs_account=True,
        timeout_seconds=600.0,
        account_pool="threads",
    ),
}


class JobError(RuntimeError):
    """The job cannot run this source (unknown platform scraper, bad setup)."""


@dataclass
class JobResult:
    outcome: str | None  # None: the source was not due and nothing was recorded
    run_id: int | None = None
    exit_code: int | None = None
    error: str | None = None
    ingest: IngestResult | None = None
    log: list[str] = field(default_factory=list)
    alerts: list[alerts.Alert] = field(default_factory=list)  # raised by this run
    warnings: list[str] = field(default_factory=list)  # the scraper's SCRAPER_WARNING lines


def scraper_for(platform: str) -> ScraperSpec:
    try:
        return SCRAPERS[platform]
    except KeyError:
        raise JobError(
            f"no scraper program for platform {platform!r} (have: {', '.join(sorted(SCRAPERS))})"
        ) from None


def run_job(
    conn: psycopg.Connection,
    source: Source,
    *,
    clock: Callable[[], datetime],
    lock_dir: Path,
    scraper: ScraperSpec | None = None,
    force: bool = False,
    lease_wait: timedelta = timedelta(0),
    sleep: Callable[[float], None] = time.sleep,
) -> JobResult:
    """Run one job for ``source``. ``conn`` acts as ingest_writer, in autocommit mode.
    ``lease_wait``: how long to wait for an account another job holds (step 4)."""
    if not conn.autocommit:
        raise ValueError("run_job needs a connection in autocommit mode")
    spec = scraper if scraper is not None else scraper_for(source.platform)
    with source_lock(lock_dir, source.id) as held:
        if not held:
            now = _aware(clock())
            run_id = _insert_run(conn, source.id, now)
            _finish_run(conn, run_id, now, "skipped_locked", None, None,
                        "another job for this source is still running", None)
            return JobResult("skipped_locked", run_id, error="another job for this source is still running")
        return _run_locked(conn, source, spec, clock, force, lease_wait, sleep)


def _run_locked(
    conn: psycopg.Connection,
    source: Source,
    spec: ScraperSpec,
    clock: Callable[[], datetime],
    force: bool,
    lease_wait: timedelta,
    sleep: Callable[[float], None],
) -> JobResult:
    now = _aware(clock())
    state = _load_state(conn, source.id)
    if not force and state.next_due_at is not None and state.next_due_at > now:
        return JobResult(None, log=[f"not due until {state.next_due_at.isoformat()}"])
    interval = effective_interval(source, state.hot_until, now)
    run_id = _insert_run(conn, source.id, now)

    ran: list[_Attempt] = []
    unavailable: list[str] = []  # why each skipped attempt found no account
    for number, pool in enumerate(spec.pools(source), start=1):
        if ran and not ran[-1].refused:
            break  # attempt 2 only after attempt 1 exits 3, or found no account
        held: accounts.Lease | None = None
        if pool is not None:
            try:
                lease_now = now if number == 1 else _aware(clock())
                held = _lease_waiting(conn, source, pool, spec, clock, lease_now, lease_wait, sleep)
            except accounts.CredentialPathError as exc:
                attempt = _Attempt(number, pool, None, outcome="failed", error=str(exc))
                _record_attempt(conn, run_id, attempt)
                ran.append(attempt)
                break
            if held is None:
                reason = accounts.unavailable_reason(conn, pool, now=_aware(clock()))
                _record_attempt(conn, run_id, _Attempt(number, pool, None, skipped_reason=reason))
                unavailable.append(f"no {pool} account available within budget ({reason})")
                continue
        attempt = _run_attempt(conn, source, spec, state.cursor, run_id, number, pool, held, clock)
        _record_attempt(conn, run_id, attempt)
        ran.append(attempt)
        if attempt.failure is not None:
            break

    if not ran:
        error = "; ".join(unavailable)
        _finish_run(conn, run_id, now, "skipped_no_account", None, None, error, None)
        # Not a source failure: try again after the normal interval.
        conn.execute(
            "UPDATE ingest.source_state SET next_due_at = %s, last_run_at = %s WHERE source_id = %s",
            (_minute_of(now) + interval, now, source.id),
        )
        result = JobResult("skipped_no_account", run_id, error=error)
        result.alerts = alerts.check(conn, now=now)
        return result

    # One run: the last attempt's outcome and exit code, the items and requests of all.
    last = ran[-1]
    result = JobResult(last.outcome, run_id, exit_code=last.exit_code, error=last.error)
    if len(ran) == 1 and unavailable and spec.fallback_pool and last.number == 1 and last.refused:
        # Refused, and no account to fall back on: the error names both.
        result.error = f"{last.error}; fallback: {'; '.join(unavailable)}"
    elif last.number == 2 and len(ran) == 1:
        result.log.append(f"attempt 1 skipped: {'; '.join(unavailable)}")
    result.ingest = _sum_ingest([a.ingest for a in ran])
    for attempt in ran:
        result.log.extend(attempt.log)
        result.warnings.extend(attempt.warnings)
    with_account = [a for a in ran if a.account_id is not None]
    requests_used = sum(a.requests_used or 0 for a in with_account) if with_account else None
    finished = last.finished or now
    failure = last.failure

    try:
        _update_state(conn, source.id, state, now, interval, result)
        _finish_run(conn, run_id, finished, result.outcome, result.exit_code, result.ingest, result.error,
                    requests_used)
    except Exception as exc:
        if failure is None:
            raise
        # The original error is the one to report; don't let this one replace it.
        print(f"observe-job: {source.id}: could not record the failed run: {exc}", file=sys.stderr)
    if failure is None:
        result.alerts = alerts.check(conn, now=finished)
        return result
    # No result reaches main() on this path, so alerts are logged here.
    try:
        for alert in alerts.check(conn, now=finished):
            print(alerts.log_line(alert), file=sys.stderr)
    except Exception as exc:
        print(f"observe-job: {source.id}: alert check failed: {exc}", file=sys.stderr)
    raise failure


@dataclass
class _Attempt:
    """One run of the scraper on one pool's lease (docs/specs/facebook-anonymous.md,
    "Recording attempts"), or an attempt skipped for want of an account."""

    number: int
    pool: str | None
    account_id: int | None
    skipped_reason: str | None = None
    outcome: str = "failed"
    exit_code: int | None = None
    timed_out: bool = False
    error: str | None = None
    ingest: IngestResult | None = None
    requests_used: int | None = None
    warnings: list[str] = field(default_factory=list)
    log: list[str] = field(default_factory=list)
    finished: datetime | None = None
    failure: Exception | None = None

    @property
    def refused(self) -> bool:
        """Exit 3: the platform refused or blocked this pool's read, so the fallback pool may
        do it. A timeout isn't, nor any other exit: an account wouldn't fix a missing page or
        a local error, and a spent budget means wait."""
        return self.exit_code == EXIT_RATE_LIMITED and not self.timed_out and self.failure is None


def _run_attempt(
    conn: psycopg.Connection,
    source: Source,
    spec: ScraperSpec,
    cursor: str | None,
    run_id: int,
    number: int,
    pool: str | None,
    held: accounts.Lease | None,
    clock: Callable[[], datetime],
) -> _Attempt:
    """Runs the scraper once with ``held`` (None: no account), ingests its output and reports
    the lease. An unexpected exception is kept in ``failure`` after the lease is reported."""
    attempt = _Attempt(number, pool, held.account_id if held is not None else None)
    started = _aware(clock())
    attempt.finished = started
    account_outcome = "error"
    try:
        with tempfile.TemporaryDirectory(prefix="observe-job-") as tmp:
            out_path = Path(tmp) / "output.jsonl"
            requests_path = Path(tmp) / "requests"
            run = _run_scraper(spec, source, cursor, held, out_path, requests_path)
            finished = _aware(clock())
            attempt.finished = finished
            attempt.exit_code = run.exit_code
            attempt.timed_out = run.timed_out
            label = f"attempt {number}" + (f" ({pool})" if pool else "")
            attempt.log.append(f"{label}: scraper exit={run.exit_code} timed_out={run.timed_out}")
            problems: list[str] = []
            if run.timed_out:
                problems.append(f"scraper timed out after {spec.timeout_seconds:g}s and was killed")
            elif run.exit_code != EXIT_OK:
                reason = EXIT_REASONS.get(run.exit_code, "scraper error")
                problems.append(f"{reason} (exit {run.exit_code})")

            if run.exit_code == EXIT_OK or out_path.exists():
                try:
                    attempt.ingest = ingest_output(conn, source, out_path, fetched_at=finished, run_id=run_id)
                except ScraperOutputError as exc:
                    problems.append(f"scraper output: {exc}")
            all_invalid = attempt.ingest is not None and attempt.ingest.all_invalid
            if all_invalid:
                problems.append(f"all {attempt.ingest.seen} items invalid")
            attempt.warnings = [
                line for line in run.stderr_tail.splitlines() if line.startswith(SCRAPER_WARNING)
            ]
            if problems and run.stderr_tail:
                problems.append(f"stderr: {run.stderr_tail}")
            if held is not None:
                attempt.requests_used = _requests_used(requests_path, held, attempt.log)
            if not problems:
                attempt.outcome = "ok"
            else:
                attempt.error = "; ".join(problems)
                read_items = attempt.ingest is not None and attempt.ingest.seen > 0 and not all_invalid
                attempt.outcome = "partial" if read_items else "failed"
            account_outcome = _account_outcome(run)
    except Exception as exc:  # recorded by the caller, then re-raised
        attempt.failure = exc
        attempt.outcome = "failed"
        attempt.error = f"job error: {type(exc).__name__}: {exc}"
        account_outcome = "error"
        if held is not None:
            attempt.requests_used = held.request_budget  # unknown: count the whole budget
    if held is not None:
        try:
            accounts.report(conn, held, account_outcome, attempt.requests_used or 0,
                            now=attempt.finished, error=attempt.error)
        except Exception as exc:
            if attempt.failure is None:
                raise
            print(f"observe-job: {source.id}: could not report the account: {exc}", file=sys.stderr)
    return attempt


def _account_outcome(run: _ScraperRun) -> str:
    """What the pool hears about a run. An exit 3 whose refusal warnings are all page-specific
    (``observe.ingest.refusals``: this page isn't served logged out, others may be) is ``ok``,
    so the egress identity isn't cooled for one page; it still falls back to an account."""
    if run.timed_out:
        return "error"
    outcome = ACCOUNT_OUTCOMES.get(run.exit_code, "error")
    if outcome == "rate_limited" and not refusals.cools_pool(run.stderr_tail):
        return "ok"
    return outcome


def _record_attempt(conn: psycopg.Connection, run_id: int, attempt: _Attempt) -> None:
    conn.execute(
        """
        INSERT INTO ingest.fetch_attempts (run_id, attempt, pool, account_id, skipped_reason, exit_code,
                                           requests_used, items_seen, error)
        VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s)
        """,
        (run_id, attempt.number, attempt.pool, attempt.account_id, attempt.skipped_reason,
         attempt.exit_code, attempt.requests_used, attempt.ingest.seen if attempt.ingest else 0,
         attempt.error),
    )


def record_attempt(
    conn: psycopg.Connection,
    run_id: int,
    number: int,
    pool: str | None,
    *,
    account_id: int | None = None,
    skipped_reason: str | None = None,
    exit_code: int | None = None,
    requests_used: int | None = None,
    items_seen: int = 0,
    error: str | None = None,
) -> None:
    """One ``ingest.fetch_attempts`` row, for jobs that keep their own attempt state (the
    context job)."""
    attempt = _Attempt(number, pool, account_id, skipped_reason=skipped_reason, exit_code=exit_code,
                       requests_used=requests_used, error=error)
    attempt.ingest = IngestResult(seen=items_seen)
    _record_attempt(conn, run_id, attempt)


def _sum_ingest(results: list[IngestResult | None]) -> IngestResult | None:
    """The items of every attempt, the cursor of the last one that read."""
    present = [r for r in results if r is not None]
    if not present:
        return None
    total = IngestResult()
    for r in present:
        total.seen += r.seen
        total.new += r.new
        total.versioned += r.versioned
        total.refreshed += r.refreshed
        total.unchanged += r.unchanged
        total.invalid += r.invalid
        total.nothing_to_read += r.nothing_to_read
    last = results[-1]
    if last is not None:
        total.has_cursor, total.cursor = last.has_cursor, last.cursor
    return total


# --- schedule -----------------------------------------------------------------


def effective_interval(source: Source, hot_until: datetime | None, now: datetime) -> timedelta:
    """The hot interval while hot_until is in the future, else the normal interval."""
    if hot_until is not None and hot_until > now and source.hot_interval_minutes is not None:
        return timedelta(minutes=source.hot_interval_minutes)
    return timedelta(minutes=source.interval_minutes)


def _minute_of(moment: datetime) -> datetime:
    """The start of the minute. Cron ticks are minute-aligned but a job starts some seconds
    after its tick; next due times must not inherit those seconds, or a tick starting a
    little earlier in its minute would find the source not yet due."""
    return moment.replace(second=0, microsecond=0)


def backoff(consecutive_failures: int) -> timedelta:
    if consecutive_failures <= 0:
        return timedelta(0)
    return min(BACKOFF_BASE * 2 ** min(consecutive_failures - 1, 16), BACKOFF_MAX)


# --- database ---------------------------------------------------------------------


@dataclass(frozen=True)
class _State:
    next_due_at: datetime | None
    cursor: str | None
    hot_until: datetime | None
    consecutive_failures: int


def _load_state(conn: psycopg.Connection, source_id: str) -> _State:
    # The job creates each source's row; the pipeline may only update hot_until.
    conn.execute(
        "INSERT INTO ingest.source_state (source_id) VALUES (%s) ON CONFLICT (source_id) DO NOTHING",
        (source_id,),
    )
    row = conn.execute(
        "SELECT next_due_at, cursor, hot_until, consecutive_failures"
        " FROM ingest.source_state WHERE source_id = %s",
        (source_id,),
    ).fetchone()
    assert row is not None  # inserted just above
    return _State(*row)


def _update_state(
    conn: psycopg.Connection,
    source_id: str,
    state: _State,
    started: datetime,
    interval: timedelta,
    result: JobResult,
) -> None:
    # A failed run keeps the stored cursor: nothing it read can be trusted to move it.
    moves_cursor = result.outcome != "failed" and result.ingest is not None and result.ingest.has_cursor
    cursor = result.ingest.cursor if moves_cursor and result.ingest else state.cursor
    base = _minute_of(started)
    if result.outcome == "ok":
        conn.execute(
            "UPDATE ingest.source_state SET next_due_at = %s, cursor = %s, last_run_at = %s,"
            " last_success_at = %s, consecutive_failures = 0 WHERE source_id = %s",
            (base + interval, cursor, started, started, source_id),
        )
        return
    failures = state.consecutive_failures + 1
    conn.execute(
        "UPDATE ingest.source_state SET next_due_at = %s, cursor = %s, last_run_at = %s,"
        " consecutive_failures = %s WHERE source_id = %s",
        (base + interval + backoff(failures), cursor, started, failures, source_id),
    )


def _lease_waiting(
    conn: psycopg.Connection,
    source: Source,
    pool: str,
    spec: ScraperSpec,
    clock: Callable[[], datetime],
    now: datetime,
    lease_wait: timedelta,
    sleep: Callable[[float], None],
) -> accounts.Lease | None:
    deadline = now + lease_wait
    while True:
        held = accounts.lease(
            conn, pool, source.id, now=now,
            duration=timedelta(seconds=spec.timeout_seconds) + LEASE_MARGIN,
        )
        if held is not None or now >= deadline or not accounts.worth_waiting_for(conn, pool, now=now):
            return held
        sleep(LEASE_POLL_SECONDS)
        now = _aware(clock())


def _insert_run(conn: psycopg.Connection, source_id: str, started: datetime) -> int:
    row = conn.execute(
        "INSERT INTO ingest.fetch_runs (source_id, started_at) VALUES (%s, %s) RETURNING id",
        (source_id, started),
    ).fetchone()
    assert row is not None  # INSERT ... RETURNING always returns the row
    return row[0]


def _finish_run(
    conn: psycopg.Connection,
    run_id: int,
    finished: datetime,
    outcome: str,
    exit_code: int | None,
    counts: IngestResult | None,
    error: str | None,
    requests_used: int | None,
) -> None:
    """``requests_used``: the account requests the run was charged; None without an account."""
    counts = counts or IngestResult()
    conn.execute(
        """
        UPDATE ingest.fetch_runs SET finished_at = %s, outcome = %s, exit_code = %s,
               items_seen = %s, items_new = %s, items_versioned = %s, items_invalid = %s, error = %s,
               requests_used = %s
         WHERE id = %s
        """,
        (finished, outcome, exit_code, counts.seen, counts.new, counts.versioned,
         counts.invalid, error, requests_used, run_id),
    )


# --- scraper process -----------------------------------------------------------


@dataclass(frozen=True)
class _ScraperRun:
    exit_code: int | None  # None when it was killed after the timeout
    timed_out: bool
    stderr_tail: str


def _run_scraper(
    spec: ScraperSpec,
    source: Source,
    cursor: str | None,
    held: accounts.Lease | None,
    out_path: Path,
    requests_path: Path,
) -> _ScraperRun:
    argv = list(spec.command)
    for ref in source.refs:  # a list reference: one --ref per query (docs/specs/threads.md)
        argv += ["--ref", ref]
    argv += ["--output", str(out_path)]
    if cursor is not None:
        argv += ["--cursor", cursor]
    if source.options:
        argv += ["--options", json.dumps(dict(source.options), ensure_ascii=False)]
    return run_program(argv, held, spec.timeout_seconds, out_path, requests_path)


def run_program(
    argv: list[str],
    held: accounts.Lease | None,
    timeout_seconds: float,
    out_path: Path,
    requests_path: Path,
) -> _ScraperRun:
    """Runs a scraper (or a resolver in resolve mode) under the scraper contract: no
    database variables, the leased account's credentials and budget, its own process
    group, killed past its time limit; stdout and stderr kept next to ``out_path``."""
    argv = list(argv)
    env = {k: v for k, v in os.environ.items() if not k.startswith("DATABASE_")}
    if held is not None:
        argv += ["--credentials", str(held.credential_path)]
        env["OBSERVE_REQUEST_BUDGET"] = str(held.request_budget)
        env["OBSERVE_REQUESTS_FILE"] = str(requests_path)
    log_path = out_path.with_name("scraper.log")
    with log_path.open("wb") as log:
        proc = subprocess.Popen(
            argv, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
            start_new_session=True,  # its own process group, so a timeout kills its children too
        )
        timed_out = False
        try:
            proc.wait(timeout=timeout_seconds)
        except subprocess.TimeoutExpired:
            timed_out = True
            _kill_group(proc)
    tail = log_path.read_bytes()[-STDERR_TAIL_CHARS:].decode("utf-8", errors="replace").strip()
    return _ScraperRun(None if timed_out else proc.returncode, timed_out, tail)


def _kill_group(proc: subprocess.Popen) -> None:
    for sig, grace in ((signal.SIGTERM, KILL_GRACE_SECONDS), (signal.SIGKILL, None)):
        try:
            os.killpg(proc.pid, sig)
        except ProcessLookupError:
            pass  # the whole group has already exited; wait() below reaps the leader
        try:
            proc.wait(timeout=grace)
            return
        except subprocess.TimeoutExpired:
            continue


def _requests_used(path: Path, held: accounts.Lease, log: list[str]) -> int:
    try:
        text = path.read_text(encoding="utf-8").strip()
    except FileNotFoundError:
        log.append(f"scraper did not report its requests; counting the whole budget ({held.request_budget})")
        return held.request_budget
    try:
        used = int(text)
    except ValueError:
        log.append(f"scraper reported unreadable requests {text!r}; counting the whole budget")
        return held.request_budget
    if used < 0:
        log.append(f"scraper reported negative requests {used}; counting the whole budget")
        return held.request_budget
    return used


def _aware(moment: datetime) -> datetime:
    if moment.tzinfo is None:
        raise ValueError("the job clock must return timezone-aware datetimes")
    return moment


# --- CLI ------------------------------------------------------------------------


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="observe-job",
        description="Run one source's ingestion job, or (--context RESOLVER) one resolver's context job.",
    )
    parser.add_argument("source_id", nargs="?")
    parser.add_argument("--context", metavar="RESOLVER",
                        help="run this resolver's context job (docs/specs/context-requests.md)")
    parser.add_argument("--sources", type=Path, default=registry.default_sources_path(),
                        help=f"path to sources.yaml (default: ${registry.SOURCES_FILE_ENV} when that file exists,"
                             f" else {registry.LIVE_SOURCES})")
    parser.add_argument("--force", action="store_true", help="run even when the source is not due")
    parser.add_argument("-v", "--verbose", action="store_true", help="print the run's details")
    args = parser.parse_args(argv)
    if (args.source_id is None) == (args.context is None):
        parser.error("give a source id or --context RESOLVER")

    from observe.db import MissingDsnError, connect

    if args.context is not None:
        return _context_main(args, connect, MissingDsnError)

    try:
        source = registry.get_source(registry.load_sources(args.sources), args.source_id)
        if not source.enabled and not args.force:
            print(f"observe-job: source {source.id!r} is disabled (use --force to run it anyway)",
                  file=sys.stderr)
            return 2
        with connect("ingest", autocommit=True) as conn:
            result = run_job(conn, source, clock=lambda: datetime.now(timezone.utc),
                             lock_dir=default_lock_dir(), force=args.force, lease_wait=LEASE_WAIT)
    except (registry.RegistryError, JobError, MissingDsnError, psycopg.Error, OSError) as exc:
        print(f"observe-job: {args.source_id}: {exc}", file=sys.stderr)
        return 1
    for alert in result.alerts:
        print(alerts.log_line(alert), file=sys.stderr)
    for warning in result.warnings:
        print(f"observe-job: {source.id}: {warning}", file=sys.stderr)
    if args.verbose:
        for line in result.log:
            print(f"observe-job: {line}", file=sys.stderr)
        counts = result.ingest
        print(
            f"observe-job: {source.id}: outcome={result.outcome} run_id={result.run_id}"
            f" exit={result.exit_code}"
            + (f" seen={counts.seen} new={counts.new} versioned={counts.versioned}"
               f" unchanged={counts.unchanged} invalid={counts.invalid}" if counts else "")
            + (f" error={result.error}" if result.error else ""),
            file=sys.stderr,
        )
    if result.outcome in ("failed", "partial"):
        print(f"observe-job: {source.id}: {result.outcome}: {result.error}", file=sys.stderr)
        return 1
    return 0


def _context_main(args: argparse.Namespace, connect, missing_dsn) -> int:
    from observe.ingest.context_job import run_context_job
    from observe.ingest.resolvers import RESOLVERS

    subject = f"context.{args.context}"
    try:
        text = args.sources.read_text(encoding="utf-8")
        job = registry.get_context_job(registry.parse_context(text), args.context)
        if not job.enabled and not args.force:
            print(f"observe-job: {subject} is disabled (use --force to run it anyway)", file=sys.stderr)
            return 2
        with connect("ingest", autocommit=True) as conn:
            result = run_context_job(conn, job, RESOLVERS[args.context], clock=lambda: datetime.now(timezone.utc),
                                     lock_dir=default_lock_dir(), lease_wait=LEASE_WAIT)
    except (registry.RegistryError, missing_dsn, psycopg.Error, OSError) as exc:
        print(f"observe-job: {subject}: {exc}", file=sys.stderr)
        return 1
    for alert in result.alerts:
        print(alerts.log_line(alert), file=sys.stderr)
    if args.verbose:
        for line in result.log:
            print(f"observe-job: {line}", file=sys.stderr)
        print(f"observe-job: {subject}: outcome={result.outcome} run_id={result.run_id} exit={result.exit_code}"
              + (f" error={result.error}" if result.error else ""), file=sys.stderr)
    if result.outcome in ("failed", "partial"):
        print(f"observe-job: {subject}: {result.outcome}: {result.error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
