"""Context jobs (docs/specs/context-requests.md, "Ingestion: context jobs and resolvers"):
one resolver's run over the open context requests of the ledger.

``observe-job --context <resolver>`` (one cron line per enabled resolver) runs, in order:

1. take the resolver's lock (held → ``skipped_locked`` run);
2. claim a batch of its oldest open requests (and claims past their time: a run that
   died), each until the run's time limit; none → exit, no record;
3. lease an account when the resolver needs one: from its pool, or (no account there) from
   its fallback pool; none in either → the claims are let go, ``skipped_no_account``;
4. run the resolver in resolve mode with an input file of the requests; when it exits 3 on
   its first pool (docs/specs/facebook-anonymous.md), lease from the fallback pool and run it
   again on the requests it deferred (none available: they are let go, uncounted);
5. store each context it found under its request's item (ingest errors as for sources);
6. answer each request: ``resolved`` with its contexts; ``unresolvable`` when every target
   came back with nothing (none, gone, private, unsupported); otherwise (a target failed,
   or the request has no answer line) try it again on a later run, and after
   ``MAX_ATTEMPTS`` answer ``unresolvable`` with the targets ``failed``;
7. report each attempt's account, record each attempt (``ingest.fetch_attempts``), update the
   resolver's source state (failures in a row, so alerts work as for sources), finish the
   fetch run (the last attempt's outcome, items and requests summed) and check alerts.

The subject of the run's records (fetch runs, source state, lock, alerts) is
``context.<resolver>``. Outcomes: ``ok`` when the resolver exits 0 with a readable output;
otherwise ``partial`` when it answered or found something, else ``failed``.
"""

from __future__ import annotations

import json
import sys
import tempfile
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any

import psycopg
from psycopg.types.json import Jsonb

from observe.ingest import accounts, alerts
from observe.ingest.job import (
    EXIT_OK,
    EXIT_RATE_LIMITED,
    EXIT_REASONS,
    LEASE_MARGIN,
    LEASE_POLL_SECONDS,
    JobResult,
    _account_outcome,
    _finish_run,
    _insert_run,
    _load_state,
    _requests_used,
    _update_state,
    record_attempt,
    run_program,
)
from observe.ingest.locks import source_lock
from observe.ingest.registry import ContextJob
from observe.ingest.resolvers import RESULTS, Parent, Resolver, adapt_context
from observe.ingest.runner import IngestResult, ingest_context, record_error

MAX_ATTEMPTS = 3
NOTHING = ("none", "gone", "private", "unsupported")


@dataclass
class Claimed:
    id: int
    raw_item_id: int
    targets: list[dict[str, Any]]
    parent: Parent
    attempts: int
    contexts: list[dict[str, Any]] = field(default_factory=list)
    answer: list[dict[str, Any]] | None = None
    # The resolver didn't try it (it stopped first): let go, no attempt counted.
    deferred: str | None = None
    # Why it would be tried again: the problems of the attempt that last had it.
    retry_reason: str | None = None


def run_context_job(
    conn: psycopg.Connection,
    job: ContextJob,
    resolver: Resolver,
    *,
    clock: Callable[[], datetime],
    lock_dir: Path,
    lease_wait: timedelta = timedelta(0),
    sleep: Callable[[float], None] = time.sleep,
) -> JobResult:
    """One context job run. ``conn`` acts as ingest_writer, in autocommit mode."""
    if not conn.autocommit:
        raise ValueError("run_context_job needs a connection in autocommit mode")
    with source_lock(lock_dir, job.subject) as held_lock:
        now = clock()
        if not held_lock:
            run_id = _insert_run(conn, job.subject, now)
            error = "another run of this context job is still running"
            _finish_run(conn, run_id, now, "skipped_locked", None, None, error, None)
            return JobResult("skipped_locked", run_id, error=error)
        claimed = _claim(conn, resolver.id, job, now)
        if not claimed:
            return JobResult(None, log=["no open requests"])
        return _run_claimed(conn, job, resolver, claimed, clock, now, lease_wait, sleep)


def _run_claimed(
    conn: psycopg.Connection,
    job: ContextJob,
    resolver: Resolver,
    claimed: list[Claimed],
    clock: Callable[[], datetime],
    now: datetime,
    lease_wait: timedelta,
    sleep: Callable[[float], None],
) -> JobResult:
    state = _load_state(conn, job.subject)
    run_id = _insert_run(conn, job.subject, now)
    interval = timedelta(minutes=job.interval_minutes)
    counts = IngestResult()
    ran: list[_ContextAttempt] = []
    unavailable: list[str] = []
    for number, pool in enumerate(resolver.pools(), start=1):
        if ran and not ran[-1].refused:
            break  # attempt 2 only after attempt 1 exits 3, or found no account
        pending = [c for c in claimed if c.answer is None and not c.contexts]
        if ran:
            pending = [c for c in pending if c.deferred is not None]
            if not pending:
                break
            for c in pending:
                c.deferred = None  # the fallback tries them
        held: accounts.Lease | None = None
        if pool is not None:
            held = _lease(conn, pool, job, clock, now if number == 1 else clock(), lease_wait, sleep)
            if held is None:
                reason = accounts.unavailable_reason(conn, pool, now=clock())
                record_attempt(conn, run_id, number, pool, skipped_reason=reason)
                unavailable.append(f"no {pool} account available within budget ({reason})")
                if ran:
                    for c in pending:  # still not tried: let go below, no attempt counted
                        c.deferred = "no fallback account"
                continue
        attempt = _attempt(conn, job, resolver, pending, held, number, pool, run_id, counts, clock, now)
        if attempt.failure is None:
            for c in pending:
                c.retry_reason = attempt.why_retry
        record_attempt(conn, run_id, number, pool, account_id=attempt.account_id, exit_code=attempt.exit_code,
                       requests_used=attempt.requests_used, items_seen=attempt.items_seen, error=attempt.error)
        ran.append(attempt)
        if attempt.failure is not None:
            break

    if not ran:
        _release(conn, claimed)
        error = "; ".join(unavailable)
        _finish_run(conn, run_id, now, "skipped_no_account", None, None, error, None)
        result = JobResult("skipped_no_account", run_id, error=error)
        result.alerts = alerts.check(conn, now=now)
        return result

    last = ran[-1]
    result = JobResult(last.outcome, run_id, exit_code=last.exit_code, error=last.error)
    if last.refused and unavailable and last.number == 1:
        # Refused, and no account to fall back on: the error names both.
        result.error = f"{last.error}; fallback: {'; '.join(unavailable)}"
    for attempt in ran:
        result.log.extend(attempt.log)
    result.ingest = counts
    with_account = [a for a in ran if a.account_id is not None]
    requests_used = sum(a.requests_used or 0 for a in with_account) if with_account else None
    finished = last.finished
    failure = last.failure
    if failure is None:
        _answer(conn, claimed, finished, last.why_retry)
    try:
        _update_state(conn, job.subject, state, now, interval, result)
        _finish_run(conn, result.run_id, finished, result.outcome, result.exit_code, counts, result.error,
                    requests_used)
    except Exception as exc:
        if failure is None:
            raise
        print(f"observe-job: {job.subject}: could not record the failed run: {exc}", file=sys.stderr)
    if failure is not None:
        # A crash counts as a failed attempt for every request still claimed: one that
        # always crashes the run ends answered `failed`, not retried forever.
        try:
            _answer(conn, [c for c in claimed if not c.contexts], finished, result.error or "context job error")
        except Exception as exc:
            print(f"observe-job: {job.subject}: could not count the failed attempt: {exc}", file=sys.stderr)
        raise failure
    result.alerts = alerts.check(conn, now=finished)
    return result


@dataclass
class _ContextAttempt:
    """One run of the resolver on one pool's lease (docs/specs/facebook-anonymous.md)."""

    account_id: int | None
    number: int = 1
    outcome: str = "failed"
    exit_code: int | None = None
    timed_out: bool = False
    error: str | None = None
    why_retry: str = "no answer for this request"
    requests_used: int | None = None
    items_seen: int = 0
    finished: datetime | None = None
    log: list[str] = field(default_factory=list)
    failure: Exception | None = None

    @property
    def refused(self) -> bool:
        return self.exit_code == EXIT_RATE_LIMITED and not self.timed_out and self.failure is None


def _attempt(
    conn: psycopg.Connection,
    job: ContextJob,
    resolver: Resolver,
    pending: list[Claimed],
    held: accounts.Lease | None,
    number: int,
    pool: str | None,
    run_id: int,
    counts: IngestResult,
    clock: Callable[[], datetime],
    now: datetime,
) -> _ContextAttempt:
    """Runs the resolver once on ``pending`` with ``held``, stores what it found into the claims
    and ``counts``, and reports the lease. Requests are answered by the caller, after the last
    attempt."""
    attempt = _ContextAttempt(held.account_id if held is not None else None, number=number, finished=now)
    seen_before = counts.seen
    account_outcome = "error"
    try:
        with tempfile.TemporaryDirectory(prefix="observe-context-") as tmp:
            input_path = Path(tmp) / "requests.jsonl"
            out_path = Path(tmp) / "output.jsonl"
            requests_path = Path(tmp) / "requests"
            with input_path.open("w", encoding="utf-8") as f:
                for c in pending:
                    f.write(json.dumps({
                        "request": c.id, "source_id": c.parent.source_id,
                        "external_id": c.parent.external_id, "url": c.parent.url, "targets": c.targets,
                    }, ensure_ascii=False) + "\n")
            argv = [*resolver.command, "--resolve", str(input_path), "--output", str(out_path)]
            run = run_program(argv, held, job.timeout_seconds, out_path, requests_path)
            finished = clock()
            attempt.finished = finished
            attempt.exit_code = run.exit_code
            attempt.timed_out = run.timed_out
            attempt.log.append(f"attempt {number}" + (f" ({pool})" if pool else "")
                               + f": resolver exit={run.exit_code} timed_out={run.timed_out}")
            problems: list[str] = []
            if run.timed_out:
                problems.append(f"resolver timed out after {job.timeout_seconds}s and was killed")
            elif run.exit_code != EXIT_OK:
                problems.append(f"{EXIT_REASONS.get(run.exit_code, 'resolver error')} (exit {run.exit_code})")
            read_anything = False
            if out_path.exists():
                read_anything = _read_output(conn, out_path, pending, counts, run_id, finished, problems)
            elif run.exit_code == EXIT_OK:
                problems.append("resolver output: missing")
            unanswered = [c.id for c in pending if c.answer is None and not c.contexts and c.deferred is None]
            if unanswered and run.exit_code == EXIT_OK:
                problems.append(f"no answer for {len(unanswered)} of {len(pending)} requests")
            if problems and run.stderr_tail:
                problems.append(f"stderr: {run.stderr_tail}")
            attempt.why_retry = "; ".join(problems) or attempt.why_retry
            if held is not None:
                attempt.requests_used = _requests_used(requests_path, held, attempt.log)
            account_outcome = _account_outcome(run)
            if not problems:
                attempt.outcome = "ok"
            else:
                attempt.error = "; ".join(problems)
                attempt.outcome = "partial" if read_anything else "failed"
    except Exception as exc:  # recorded by the caller, then re-raised
        attempt.failure = exc
        attempt.outcome = "failed"
        attempt.error = f"context job error: {type(exc).__name__}: {exc}"
        if held is not None:
            attempt.requests_used = held.request_budget  # unknown: count the whole budget
    attempt.items_seen = counts.seen - seen_before
    if held is not None:
        try:
            accounts.report(conn, held, account_outcome, attempt.requests_used or 0, now=attempt.finished,
                            error=attempt.error)
        except Exception as exc:
            if attempt.failure is None:
                raise
            print(f"observe-job: {job.subject}: could not report the account: {exc}", file=sys.stderr)
    return attempt


def _claim(conn: psycopg.Connection, resolver: str, job: ContextJob, now: datetime) -> list[Claimed]:
    until = now + timedelta(seconds=job.timeout_seconds) + LEASE_MARGIN
    rows = conn.execute(
        """
        UPDATE ingest.context_requests r SET state = 'claimed', claimed_until = %(until)s
          FROM (SELECT c.id FROM ingest.context_requests c
                 WHERE c.resolver = %(resolver)s
                   AND (c.state = 'open' OR (c.state = 'claimed' AND c.claimed_until <= %(now)s))
                 ORDER BY c.requested_at, c.id
                 LIMIT %(batch)s
                 FOR UPDATE SKIP LOCKED) pick
         WHERE r.id = pick.id
        RETURNING r.id, r.raw_item_id, r.targets, r.attempts
        """,
        {"until": until, "resolver": resolver, "now": now, "batch": job.batch},
    ).fetchall()
    if not rows:
        return []
    parents = {
        row[0]: Parent(row[1], row[2], row[3])
        for row in conn.execute(
            "SELECT id, source_id, external_id, url FROM ingest.raw_items WHERE id = ANY(%s)",
            ([r[1] for r in rows],),
        )
    }
    return [Claimed(r[0], r[1], r[2], parents[r[1]], r[3]) for r in sorted(rows)]


def _lease(conn, platform, job, clock, now, lease_wait, sleep) -> accounts.Lease | None:
    deadline = now + lease_wait
    while True:
        held = accounts.lease(conn, platform, job.subject, now=now,
                              duration=timedelta(seconds=job.timeout_seconds) + LEASE_MARGIN)
        if held is not None or now >= deadline or not accounts.worth_waiting_for(conn, platform, now=now):
            return held
        sleep(LEASE_POLL_SECONDS)
        now = clock()


def _release(conn: psycopg.Connection, claimed: list[Claimed]) -> None:  # no account: nothing tried
    """Lets claims go without counting an attempt (nothing was tried)."""
    conn.execute(
        "UPDATE ingest.context_requests SET state = 'open', claimed_until = NULL"
        " WHERE id = ANY(%s) AND state = 'claimed'",
        ([c.id for c in claimed],),
    )


def _read_output(
    conn: psycopg.Connection,
    path: Path,
    claimed: list[Claimed],
    counts: IngestResult,
    run_id: int,
    fetched_at: datetime,
    problems: list[str],
) -> bool:
    """Stores the contexts and collects the answers; True if anything usable was read."""
    by_id = {c.id: c for c in claimed}
    read_anything = False
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        problems.append(f"resolver output: {exc}")
        return False
    for line in text.splitlines():
        if not line.strip():
            continue
        try:
            entry = json.loads(line)
        except json.JSONDecodeError as exc:
            problems.append(f"resolver output: unreadable line: {exc}")
            continue
        key = entry.get("request", entry.get("answer", entry.get("defer"))) if isinstance(entry, dict) else None
        request = by_id.get(key)
        if request is None:
            problems.append(f"resolver output: a line for no claimed request: {line[:200]}")
            continue
        if "item" in entry:
            try:
                env = {**adapt_context(entry["item"], request.parent, fetched_at), "payload": entry["item"]}
            except ValueError as exc:
                record_error(conn, counts, run_id, request.parent.source_id, line, f"context: {exc}")
                continue
            raw_item_id = ingest_context(conn, request.parent.source_id, env, line, counts, run_id)
            if raw_item_id is not None:
                request.contexts.append({"kind": env["item_kind"], "raw_item_id": raw_item_id})
                read_anything = True
        elif "defer" in entry:
            request.deferred = str(entry.get("reason") or "deferred by the resolver")
        elif "answer" in entry:
            targets = entry.get("targets")
            if not isinstance(targets, list) or not all(
                isinstance(t, dict) and t.get("result") in RESULTS for t in targets
            ):
                problems.append(f"resolver output: request {request.id}: targets must each have a result"
                                f" ({', '.join(RESULTS)})")
                continue
            request.answer = targets
            read_anything = True
        else:
            problems.append(f"resolver output: request {request.id}: a line that is neither item nor answer")
    return read_anything


def _answer(conn: psycopg.Connection, claimed: list[Claimed], now: datetime, default_reason: str) -> None:
    """Answers or retries each claimed request. A request that found contexts is resolved
    with them, whatever its other targets did (an answer is written once; the item is
    understood again with what was found). A request retried gives the reason of the attempt
    that last had it, else ``default_reason``."""
    for c in claimed:
        why_retry = c.retry_reason or default_reason
        targets = c.answer or []
        if c.deferred is not None and not c.contexts:
            _release(conn, [c])
            continue
        if c.contexts:
            _answered(conn, c, now, {"outcome": "resolved", "contexts": c.contexts, "targets": targets})
        elif c.answer is not None and targets and all(t["result"] in NOTHING for t in targets):
            _answered(conn, c, now, {"outcome": "unresolvable", "targets": targets})
        elif c.attempts + 1 >= MAX_ATTEMPTS:
            failed = [{"target": t.get("target"), "result": "failed", "reason": why_retry} for t in c.targets]
            _answered(conn, c, now, {"outcome": "unresolvable", "targets": targets or failed},
                      attempts=c.attempts + 1, error=why_retry)
        else:
            reason = next((t.get("reason") for t in targets if t["result"] == "failed"), None) or why_retry
            conn.execute(
                "UPDATE ingest.context_requests SET state = 'open', claimed_until = NULL,"
                " attempts = attempts + 1, last_error = %s WHERE id = %s AND state = 'claimed'",
                (str(reason)[:2000], c.id),
            )


def _answered(conn, c: Claimed, now: datetime, answer: dict[str, Any], *,
              attempts: int | None = None, error: str | None = None) -> None:
    conn.execute(
        "UPDATE ingest.context_requests SET state = 'answered', claimed_until = NULL, answer = %s,"
        " answered_at = %s, attempts = coalesce(%s, attempts), last_error = coalesce(%s, last_error)"
        " WHERE id = %s AND state = 'claimed'",
        (Jsonb(answer), now, attempts, error[:2000] if error else None, c.id),
    )

