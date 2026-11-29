"""Status (ingestion spec, "Status"; user stories 24–26).

``observe-status [--sources PATH] [--live-sources PATH]`` prints ingestion health:

- per source (every entry in sources.yaml): enabled, last run, last success,
  consecutive failures, next due time, the last failure's error, and fetch-run
  outcome counts and account requests made over the last 24 hours, split by pool;
- per platform whose scraper has a fallback pool (docs/specs/facebook-anonymous.md, "Status"),
  over 24 hours: the first pool's success rate (runs whose attempt 1 ended 0 or 4, out of
  runs with an attempt 1 that ran), refusals by kind (from the scraper's
  ``anonymous read refused (<kind>)`` warning, kept in the attempt's error), how many of those
  refused runs had an account to fall back on, and runs that went straight to the fallback
  pool because the first had nothing available; a resolver's line only while it is enabled;
- per account: state (and cooling end), requests in its current hour window out of
  the budget in force now (the fallback budget while it is on it, with its end), last
  ok, last error;
- context requests per resolver (docs/specs/context-requests.md): open, claimed, answered
  but not yet acknowledged by the pipeline, the oldest open one's time, and the answers of
  the last 24 hours by outcome;
- open alerts;
- first of all, a ``CONFIG`` line when the live sources.yaml differs from the file read
  (in ops, cron sync's accepted copy) or doesn't load.

It also runs the alert check (``observe.ingest.alerts.check``) first and logs any
newly raised alert to stderr, like the job runner does. ``collect`` builds the report,
``render`` turns it into text. The connection acts as ``ingest_writer`` (the alert
check writes ``ingest.alerts``), in autocommit mode.
"""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path

import psycopg

from observe.ingest import alerts, refusals, registry
from observe.ingest.accounts import HOUR
from observe.ingest.registry import Source

OUTCOME_WINDOW = timedelta(hours=24)


@dataclass(frozen=True)
class SourceStatus:
    source_id: str
    platform: str
    enabled: bool
    last_run_at: datetime | None
    last_success_at: datetime | None
    consecutive_failures: int
    next_due_at: datetime | None
    last_error: str | None  # the error of the most recent failed or partial run
    outcomes_24h: dict[str, int]
    requests_24h: int = 0  # account requests made by its runs
    requests_by_pool_24h: dict[str, int] = field(default_factory=dict)  # the same, by pool


@dataclass(frozen=True)
class FallbackStatus:
    """A platform (or a context job, ``context.<resolver>``) read on a pool with a fallback."""

    platform: str
    pool: str
    fallback_pool: str
    ran: int  # runs whose attempt 1 ran
    succeeded: int  # of those, attempt 1 ended 0 or 4
    refused: dict[str, int]  # attempt 1 exits 3, by refusal kind ("unknown" without a warning)
    fell_back: int  # of those, runs whose attempt 2 had an account and ran
    straight_to_fallback: int  # attempt 1 skipped: nothing available in the first pool


@dataclass(frozen=True)
class AccountStatus:
    id: int
    platform: str
    label: str
    state: str
    cooling_until: datetime | None
    requests_this_hour: int  # 0 once the hour window has ended
    hourly_budget: int  # the budget in force now: the fallback one until fallback_until
    last_ok_at: datetime | None
    last_error: str | None
    fallback_until: datetime | None  # set only while the account is on its fallback budget


@dataclass
class StatusReport:
    now: datetime
    sources: list[SourceStatus] = field(default_factory=list)
    accounts: list[AccountStatus] = field(default_factory=list)
    # resolver → {open, claimed, unacknowledged, oldest_open, resolved_24h, unresolvable_24h}
    queues: dict[str, dict[str, object]] = field(default_factory=dict)
    alerts: list[alerts.Alert] = field(default_factory=list)  # open alerts
    fallback_pools: list[FallbackStatus] = field(default_factory=list)
    raised: list[alerts.Alert] = field(default_factory=list)  # newly raised by this check
    notes: list[str] = field(default_factory=list)  # printed first: the sources file in use


def collect(conn: psycopg.Connection, sources: Sequence[Source], *, now: datetime) -> StatusReport:
    if now.tzinfo is None:
        raise ValueError("now must be timezone-aware")
    report = StatusReport(now=now)
    report.raised = alerts.check(conn, now=now)

    states = {
        row[0]: row[1:]
        for row in conn.execute(
            """
            SELECT s.source_id, s.last_run_at, s.last_success_at, s.consecutive_failures,
                   s.next_due_at,
                   (SELECT r.error FROM ingest.fetch_runs r
                     WHERE r.source_id = s.source_id AND r.outcome IN ('failed', 'partial')
                     ORDER BY r.started_at DESC, r.id DESC LIMIT 1)
              FROM ingest.source_state s
            """
        ).fetchall()
    }
    requests = dict(conn.execute(
        "SELECT source_id, sum(requests_used) FROM ingest.fetch_runs"
        " WHERE requests_used IS NOT NULL AND started_at > %s AND started_at <= %s"
        " GROUP BY source_id",
        (now - OUTCOME_WINDOW, now),
    ).fetchall())
    by_pool: dict[str, dict[str, int]] = {}
    for source_id, pool, used in conn.execute(
        "SELECT r.source_id, a.pool, sum(a.requests_used) FROM ingest.fetch_attempts a"
        " JOIN ingest.fetch_runs r ON r.id = a.run_id"
        " WHERE a.pool IS NOT NULL AND a.requests_used IS NOT NULL"
        " AND r.started_at > %s AND r.started_at <= %s"
        " GROUP BY r.source_id, a.pool ORDER BY r.source_id, a.pool",
        (now - OUTCOME_WINDOW, now),
    ).fetchall():
        by_pool.setdefault(source_id, {})[pool] = int(used)
    outcomes: dict[str, dict[str, int]] = {}
    for source_id, outcome, count in conn.execute(
        "SELECT source_id, outcome, count(*) FROM ingest.fetch_runs"
        " WHERE outcome IS NOT NULL AND started_at > %s AND started_at <= %s"
        " GROUP BY source_id, outcome ORDER BY source_id, outcome",
        (now - OUTCOME_WINDOW, now),
    ).fetchall():
        outcomes.setdefault(source_id, {})[outcome] = count
    for source in sources:
        last_run, last_success, failures, next_due, last_error = states.get(
            source.id, (None, None, 0, None, None)
        )
        report.sources.append(SourceStatus(
            source_id=source.id, platform=source.platform, enabled=source.enabled,
            last_run_at=last_run, last_success_at=last_success, consecutive_failures=failures,
            next_due_at=next_due, last_error=last_error if failures else None,
            outcomes_24h=outcomes.get(source.id, {}), requests_24h=int(requests.get(source.id, 0)),
            requests_by_pool_24h=by_pool.get(source.id, {}),
        ))
    report.fallback_pools = _fallback_pools(conn, sources, now)

    for row in conn.execute(
        """
        SELECT id, platform, label, state, cooling_until,
               CASE WHEN hour_window_start IS NULL OR hour_window_start <= %s
                    THEN 0 ELSE requests_this_hour END,
               CASE WHEN fallback_until > %s THEN fallback_hourly_budget ELSE hourly_budget END,
               last_ok_at, last_error,
               CASE WHEN fallback_until > %s THEN fallback_until END
          FROM ingest.accounts ORDER BY platform, label
        """,
        (now - HOUR, now, now),
    ).fetchall():
        report.accounts.append(AccountStatus(*row))

    for row in conn.execute(
        """
        SELECT resolver,
               count(*) FILTER (WHERE state = 'open' OR (state = 'claimed' AND claimed_until <= %(now)s)),
               count(*) FILTER (WHERE state = 'claimed' AND claimed_until > %(now)s),
               count(*) FILTER (WHERE state = 'answered'),
               min(requested_at) FILTER (WHERE state IN ('open', 'claimed')),
               count(*) FILTER (WHERE answered_at > %(since)s AND answer->>'outcome' = 'resolved'),
               count(*) FILTER (WHERE answered_at > %(since)s AND answer->>'outcome' = 'unresolvable')
          FROM ingest.context_requests GROUP BY resolver ORDER BY resolver
        """,
        {"now": now, "since": now - timedelta(hours=24)},
    ):
        report.queues[row[0]] = {
            "open": row[1], "claimed": row[2], "unacknowledged": row[3], "oldest_open": row[4],
            "resolved_24h": row[5], "unresolvable_24h": row[6],
        }
    report.alerts = alerts.open_alerts(conn)
    return report


def _fallback_pools(conn: psycopg.Connection, sources: Sequence[Source], now: datetime) -> list[FallbackStatus]:
    """One line per platform with a fallback pool among the sources, and per resolver with one."""
    from observe.ingest.job import SCRAPERS
    from observe.ingest.resolvers import RESOLVERS

    subjects: dict[tuple[str, str, str], list[str]] = {}
    for source in sources:
        spec = SCRAPERS.get(source.platform)
        if spec is not None and spec.needs_account and spec.fallback_pool:
            subjects.setdefault((source.platform, spec.pool(source), spec.fallback_pool), []).append(source.id)
    # A resolver's line only while it is on (the catalog cron sync publishes).
    enabled = {row[0] for row in conn.execute("SELECT id FROM ingest.context_resolvers WHERE enabled")}
    for resolver in RESOLVERS.values():
        fallback = resolver.fallback_platform
        if resolver.account_platform and fallback and resolver.id in enabled:
            subjects.setdefault((f"context.{resolver.id}", resolver.account_platform, fallback), []).append(
                f"context.{resolver.id}")
    lines = []
    for (platform, pool, fallback), ids in subjects.items():
        rows = conn.execute(
            "SELECT a.skipped_reason, a.exit_code, a.error, b.account_id IS NOT NULL"
            " FROM ingest.fetch_attempts a JOIN ingest.fetch_runs r ON r.id = a.run_id"
            " LEFT JOIN ingest.fetch_attempts b ON b.run_id = a.run_id AND b.attempt = 2"
            " WHERE a.attempt = 1 AND a.pool = %s AND r.source_id = ANY(%s)"
            " AND r.started_at > %s AND r.started_at <= %s",
            (pool, ids, now - OUTCOME_WINDOW, now),
        ).fetchall()
        ran = succeeded = straight = fell_back = 0
        refused: dict[str, int] = {}
        for skipped_reason, exit_code, error, second_ran in rows:
            if skipped_reason is not None:
                straight += 1
                continue
            ran += 1
            if exit_code in (0, 4):
                succeeded += 1
            elif exit_code == 3:
                kind = (refusals.kinds_in(error) or ["unknown"])[0]
                refused[kind] = refused.get(kind, 0) + 1
                fell_back += second_ran
        lines.append(FallbackStatus(platform, pool, fallback, ran, succeeded, dict(sorted(refused.items())),
                                    fell_back, straight))
    return lines


def render(report: StatusReport) -> str:
    lines = [*report.notes, f"observe ingestion status at {_t(report.now)}", ""]
    if report.alerts:
        for alert in report.alerts:
            lines.append(f"ALERT {alert.kind} {alert.subject} since {_t(alert.raised_at)}: {alert.detail}")
        lines.append("")
    lines.append("SOURCES")
    for s in report.sources:
        counts = " ".join(f"{k}={v}" for k, v in sorted(s.outcomes_24h.items())) or "-"
        lines.append(
            f"  {s.source_id} [{s.platform}{'' if s.enabled else ', disabled'}]"
            f" last_run={_t(s.last_run_at)} last_ok={_t(s.last_success_at)}"
            f" failures_in_a_row={s.consecutive_failures} next_due={_t(s.next_due_at)}"
            f" runs_24h: {counts}" + (f" requests_24h={s.requests_24h}" if s.requests_24h else "")
            + (" (" + " ".join(f"{pool}={n}" for pool, n in sorted(s.requests_by_pool_24h.items())) + ")"
               if s.requests_24h and s.requests_by_pool_24h else "")
        )
        if s.last_error:
            lines.append(f"    last error: {s.last_error}")
    lines.append("")
    if report.fallback_pools:
        lines.append("FALLBACK POOLS")
        for f in report.fallback_pools:
            rate = f"{f.succeeded}/{f.ran} ({round(100 * f.succeeded / f.ran)}%)" if f.ran else "0/0 (-)"
            kinds = " ".join(f"{k}={v}" for k, v in f.refused.items()) or "-"
            lines.append(
                f"  {f.platform} logged out ({f.pool}) 24h: success {rate}, refused by kind: {kinds},"
                f" fell back to {f.fallback_pool}: {f.fell_back}, straight to {f.fallback_pool}:"
                f" {f.straight_to_fallback}"
            )
        lines.append("")
    lines.append("ACCOUNTS")
    if not report.accounts:
        lines.append("  (none)")
    for a in report.accounts:
        state = a.state if a.state != "cooling" else f"cooling until {_t(a.cooling_until)}"
        lines.append(
            f"  {a.platform}/{a.label} (id {a.id}) {state}"
            f" requests_this_hour={a.requests_this_hour}/{a.hourly_budget} last_ok={_t(a.last_ok_at)}"
            + (f" (fallback budget until {_t(a.fallback_until)})" if a.fallback_until else "")
        )
        if a.last_error and (a.state != "active" or a.fallback_until):
            lines.append(f"    last error: {a.last_error}")
    lines.append("")
    lines.append("CONTEXT REQUESTS")
    for resolver, q in report.queues.items():
        oldest = q["oldest_open"]
        lines.append(
            f"  {resolver}: open={q['open']} claimed={q['claimed']} unacknowledged={q['unacknowledged']}"
            f" oldest_open={_t(oldest) if isinstance(oldest, datetime) else '-'}"
            f" 24h resolved={q['resolved_24h']} unresolvable={q['unresolvable_24h']}"
        )
    return "\n".join(lines) + "\n"


def _t(moment: datetime | None) -> str:
    return "-" if moment is None else moment.astimezone(timezone.utc).strftime("%Y-%m-%d %H:%M:%SZ")


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="observe-status", description="Show ingestion health.")
    parser.add_argument("--sources", type=Path,
                        help=f"path to sources.yaml (default: ${registry.SOURCES_FILE_ENV} when that"
                             " file exists, else --live-sources)")
    parser.add_argument("--live-sources", type=Path, default=registry.LIVE_SOURCES,
                        help="the file operators edit, compared with --sources (default: %(default)s)")
    args = parser.parse_args(argv)

    from observe.db import MissingDsnError, connect

    read = args.sources or registry.default_sources_path(args.live_sources)
    try:
        sources = registry.load_sources(read)
        with connect("ingest", autocommit=True) as conn:
            report = collect(conn, sources, now=datetime.now(timezone.utc))
        accepted = registry.accepted_copy()
        if args.sources is None and accepted is not None and read != accepted:
            report.notes = [f"CONFIG no accepted copy at {accepted} yet (the scheduler has not run"
                            f" cron sync): this report reads the live file {read}"]
        else:
            report.notes = config_notes(read, args.live_sources)
    except (registry.RegistryError, MissingDsnError, psycopg.Error, OSError, UnicodeDecodeError) as exc:
        print(f"observe-status: {exc}", file=sys.stderr)
        return 1
    for alert in report.raised:
        print(alerts.log_line(alert), file=sys.stderr)
    sys.stdout.write(render(report))
    return 0


def config_notes(read: Path, live: Path) -> list[str]:
    """A line when the file operators edit isn't the one status read: it differs, or it
    doesn't load. Jobs on the schedule read the accepted copy too, so either way the edit
    is not in effect."""
    if read.resolve() == live.resolve():
        return []
    try:
        live_text = live.read_text(encoding="utf-8")
        registry.parse_sources(live_text)
    except (OSError, UnicodeDecodeError, registry.RegistryError) as exc:
        return [f"CONFIG {live} does not load ({exc}); the schedule and this report use the"
                f" accepted copy {read}"]
    if live_text != read.read_text(encoding="utf-8"):
        return [f"CONFIG {live} differs from the accepted copy {read} that this report and the"
                " schedule use: cron sync takes an edit within a minute"]
    return []


if __name__ == "__main__":
    sys.exit(main())
