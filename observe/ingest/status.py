"""Status (ingestion spec, "Status"; user stories 24–26).

``observe-status [--sources PATH]`` prints ingestion health:

- per source (every entry in sources.yaml): enabled, last run, last success,
  consecutive failures, next due time, the last failure's error, and fetch-run
  outcome counts over the last 24 hours;
- per account: state (and cooling end), requests in its current hour window out of
  its hourly budget, last ok, last error;
- queue sizes: open comment requests;
- open alerts.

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

from observe.ingest import alerts, registry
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


@dataclass(frozen=True)
class AccountStatus:
    id: int
    platform: str
    label: str
    state: str
    cooling_until: datetime | None
    requests_this_hour: int  # 0 once the hour window has ended
    hourly_budget: int
    last_ok_at: datetime | None
    last_error: str | None


@dataclass
class StatusReport:
    now: datetime
    sources: list[SourceStatus] = field(default_factory=list)
    accounts: list[AccountStatus] = field(default_factory=list)
    queues: dict[str, int] = field(default_factory=dict)
    alerts: list[alerts.Alert] = field(default_factory=list)  # open alerts
    raised: list[alerts.Alert] = field(default_factory=list)  # newly raised by this check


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
            outcomes_24h=outcomes.get(source.id, {}),
        ))

    for row in conn.execute(
        """
        SELECT id, platform, label, state, cooling_until,
               CASE WHEN hour_window_start IS NULL OR hour_window_start <= %s
                    THEN 0 ELSE requests_this_hour END,
               hourly_budget, last_ok_at, last_error
          FROM ingest.accounts ORDER BY platform, label
        """,
        (now - HOUR,),
    ).fetchall():
        report.accounts.append(AccountStatus(*row))

    open_requests = conn.execute(
        "SELECT count(*) FROM ingest.comment_requests WHERE done_at IS NULL"
    ).fetchone()
    assert open_requests is not None  # count(*) always returns a row
    report.queues = {"comment_requests_open": open_requests[0]}
    report.alerts = alerts.open_alerts(conn)
    return report


def render(report: StatusReport) -> str:
    lines = [f"observe ingestion status at {_t(report.now)}", ""]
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
            f" runs_24h: {counts}"
        )
        if s.last_error:
            lines.append(f"    last error: {s.last_error}")
    lines.append("")
    lines.append("ACCOUNTS")
    if not report.accounts:
        lines.append("  (none)")
    for a in report.accounts:
        state = a.state if a.state != "cooling" else f"cooling until {_t(a.cooling_until)}"
        lines.append(
            f"  {a.platform}/{a.label} (id {a.id}) {state}"
            f" requests_this_hour={a.requests_this_hour}/{a.hourly_budget} last_ok={_t(a.last_ok_at)}"
        )
        if a.last_error and a.state != "active":
            lines.append(f"    last error: {a.last_error}")
    lines.append("")
    lines.append("QUEUES")
    for name, size in report.queues.items():
        lines.append(f"  {name}={size}")
    return "\n".join(lines) + "\n"


def _t(moment: datetime | None) -> str:
    return "-" if moment is None else moment.astimezone(timezone.utc).strftime("%Y-%m-%d %H:%M:%SZ")


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="observe-status", description="Show ingestion health.")
    parser.add_argument("--sources", type=Path, default=Path("sources.yaml"), help="path to sources.yaml")
    args = parser.parse_args(argv)

    from dotenv import load_dotenv

    from observe.db import MissingDsnError, connect

    load_dotenv(args.sources.resolve().parent / ".env", override=False)
    try:
        sources = registry.load_sources(args.sources)
        with connect("ingest", autocommit=True) as conn:
            report = collect(conn, sources, now=datetime.now(timezone.utc))
    except (registry.RegistryError, MissingDsnError, psycopg.Error, OSError) as exc:
        print(f"observe-status: {exc}", file=sys.stderr)
        return 1
    for alert in report.raised:
        print(alerts.log_line(alert), file=sys.stderr)
    sys.stdout.write(render(report))
    return 0


if __name__ == "__main__":
    sys.exit(main())
