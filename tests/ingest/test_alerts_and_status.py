"""Alerts and status (ingestion spec, "Status"; user stories 24–26), at the job-runner
seam: real jobs driven by the fake scraper replaying the committed RSS recordings,
and a fake clock, against a migrated database. What is checked is what the operator
sees: the alert lines a job logs, and the status report.
"""

from __future__ import annotations

import json
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace

import pytest

from observe import corpus
from observe.ingest import accounts, alerts, registry, scraper_output, status
from observe.ingest.job import ScraperSpec, run_job
from observe.ingest.platforms import rss

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
VNE = registry.get_source(SOURCES, "rss.vnexpress.thoi-su")  # interval 20
TUOITRE = registry.get_source(SOURCES, "rss.tuoitre.thoi-su")  # interval 20
FAKE_SCRAPER = Path(__file__).with_name("fake_scraper.py")
T0 = datetime(2026, 11, 6, 3, 56, 46, tzinfo=timezone.utc)


class FakeClock:
    def __init__(self, now: datetime) -> None:
        self.now = now

    def __call__(self) -> datetime:
        return self.now

    def advance(self, **delta: float) -> None:
        self.now += timedelta(**delta)


@pytest.fixture
def ingest(admin_conn, role_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute(
        "TRUNCATE ingest.context_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs, ingest.source_state, ingest.account_leases, ingest.accounts,"
        " ingest.alerts RESTART IDENTITY CASCADE"
    )


@pytest.fixture
def clock():
    return FakeClock(T0)


@pytest.fixture
def recorded(tmp_path):
    def build(fixture_id: str) -> Path:
        body = corpus.committed().fixture(fixture_id).path.read_bytes()
        path = tmp_path / f"{fixture_id}.jsonl"
        scraper_output.write(path, rss.split_feed(body))
        return path
    return build


def fake(*args: object, needs_account: bool = False) -> ScraperSpec:
    return ScraperSpec(
        command=(sys.executable, str(FAKE_SCRAPER), *map(str, args)),
        needs_account=needs_account,
        timeout_seconds=20,
    )


def run(conn, source, clock, scraper, tmp_path):
    return run_job(conn, source, clock=clock, scraper=scraper, lock_dir=tmp_path / "locks")


def failing_runs(conn, source, clock, tmp_path, count):
    results = []
    for _ in range(count):
        results.append(run(conn, source, clock, fake("--exit", 1), tmp_path))
        clock.advance(hours=7)  # past any backoff
    return results


# --- alerts -------------------------------------------------------------------------


def test_third_failed_run_in_a_row_raises_one_alert_and_later_failures_do_not_repeat_it(
    ingest, clock, tmp_path
):
    results = failing_runs(ingest, TUOITRE, clock, tmp_path, 4)

    assert [r.outcome for r in results] == ["failed"] * 4
    assert [r.alerts for r in results[:2]] == [[], []]
    [alert] = results[2].alerts
    assert (alert.kind, alert.subject, alert.raised_at) == (
        "source_failing", TUOITRE.id, T0 + timedelta(hours=14),
    )
    assert "3 failed runs in a row" in alert.detail
    assert "scraper error (exit 1)" in alert.detail
    assert results[3].alerts == []
    line = json.loads(alerts.log_line(alert))
    assert line == {
        "alert": "source_failing",
        "subject": TUOITRE.id,
        "raised_at": "2026-11-06T17:56:46Z",
        "detail": alert.detail,
    }


def test_a_successful_run_clears_the_source_alert_so_a_new_streak_alerts_again(
    ingest, clock, recorded, tmp_path
):
    failing_runs(ingest, TUOITRE, clock, tmp_path, 3)
    assert [a.subject for a in alerts.open_alerts(ingest)] == [TUOITRE.id]

    ok = run(ingest, TUOITRE, clock, fake("--replay", recorded("rss-tuoitre-20261106")), tmp_path)
    clock.advance(hours=7)

    assert ok.outcome == "ok"
    assert alerts.open_alerts(ingest) == []
    again = failing_runs(ingest, TUOITRE, clock, tmp_path, 3)
    assert [a.subject for a in again[2].alerts] == [TUOITRE.id]


def test_an_account_whose_session_expires_raises_one_alert(ingest, clock, recorded, tmp_path):
    cookie = tmp_path / "cookies.json"
    cookie.write_text("{}")
    account_id = accounts.register(ingest, "rss", "account-a", str(cookie), hourly_budget=10)

    expired = run(ingest, VNE, clock, fake("--exit", 2, "--requests", 1, needs_account=True), tmp_path)

    assert expired.outcome == "failed"
    [alert] = expired.alerts
    assert (alert.kind, alert.subject) == ("account_dead", "rss/account-a")
    assert f"account {account_id}" in alert.detail
    assert "session expired" in alert.detail
    # The dead account is never leased again, so later runs skip without a new alert.
    clock.advance(hours=7)
    skipped = run(ingest, VNE, clock, fake("--exit", 0, needs_account=True), tmp_path)
    assert (skipped.outcome, skipped.alerts) == ("skipped_no_account", [])
    # Refreshing the cookies (re-registering) clears it.
    accounts.register(ingest, "rss", "account-a", str(cookie), hourly_budget=10)
    assert alerts.check(ingest, now=clock()) == []
    assert alerts.open_alerts(ingest) == []


# --- status -------------------------------------------------------------------------


def test_status_shows_sources_accounts_queues_and_open_alerts(ingest, clock, recorded, tmp_path, role_conn):
    cookie = tmp_path / "cookies.json"
    cookie.write_text("{}")
    accounts.register(ingest, "rss", "account-a", str(cookie), hourly_budget=10)
    accounts.register(ingest, "rss", "account-b", str(cookie), hourly_budget=10)
    replay = recorded("rss-vnexpress-20261106")
    run(ingest, VNE, clock, fake("--replay", replay, "--requests", 4, needs_account=True), tmp_path)
    failing_runs(ingest, TUOITRE, clock, tmp_path, 3)  # 3 failures, 7 h apart
    role_conn("pipeline_writer").execute(  # the pipeline writes requests
        "INSERT INTO ingest.context_requests (raw_item_id, round, resolver, targets, requested_at)"
        " VALUES (1, 0, 'article', '[]', %s)", (T0,)
    )
    now = clock()  # T0 + 21 h

    report = status.collect(ingest, SOURCES, now=now)

    by_id = {s.source_id: s for s in report.sources}
    vne, tuoitre = by_id[VNE.id], by_id[TUOITRE.id]
    assert (vne.last_run_at, vne.last_success_at, vne.consecutive_failures, vne.next_due_at) == (
        T0, T0, 0, T0.replace(second=0) + timedelta(minutes=20),
    )
    assert vne.outcomes_24h == {"ok": 1}
    assert (tuoitre.last_run_at, tuoitre.last_success_at, tuoitre.consecutive_failures) == (
        T0 + timedelta(hours=14), None, 3,
    )
    # interval 20 min + backoff after the 3rd failure in a row (5 → 10 → 20 min)
    assert tuoitre.next_due_at == T0.replace(second=0) + timedelta(hours=14, minutes=40)
    assert tuoitre.outcomes_24h == {"failed": 3}
    assert tuoitre.last_error == "scraper error (exit 1)"
    never = by_id["rss.thanhnien.thoi-su"]
    assert (never.last_run_at, never.next_due_at, never.outcomes_24h) == (None, None, {})
    assert by_id["rss.nld.thoi-su"].enabled is False

    acc = {a.label: a for a in report.accounts}
    # account-a was leased first (least recently ok); its 4 requests were 21 h ago.
    assert (acc["account-a"].state, acc["account-a"].requests_this_hour,
            acc["account-a"].last_ok_at) == ("active", 0, T0)
    assert (acc["account-b"].state, acc["account-b"].last_ok_at) == ("active", None)
    assert report.queues == {"article": {
        "open": 1, "claimed": 0, "unacknowledged": 0, "oldest_open": T0,
        "resolved_24h": 0, "unresolvable_24h": 0,
    }}
    assert [(a.kind, a.subject) for a in report.alerts] == [("source_failing", TUOITRE.id)]

    text = status.render(report)
    assert TUOITRE.id in text and "ALERT source_failing" in text


def test_status_counts_requests_inside_the_current_hour_window(ingest, clock, recorded, tmp_path):
    cookie = tmp_path / "cookies.json"
    cookie.write_text("{}")
    accounts.register(ingest, "rss", "account-a", str(cookie), hourly_budget=10)
    run(ingest, VNE, clock,
        fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 4, needs_account=True),
        tmp_path)
    clock.advance(minutes=30)

    [acc] = status.collect(ingest, SOURCES, now=clock()).accounts

    assert (acc.state, acc.requests_this_hour, acc.hourly_budget) == ("active", 4, 10)


def test_status_shows_an_account_on_its_fallback_budget_and_requests_per_source(
    ingest, clock, recorded, tmp_path
):
    cookie = tmp_path / "cookies.json"
    cookie.write_text("{}")
    accounts.register(ingest, "rss", "account-a", str(cookie), hourly_budget=10,
                      fallback_hourly_budget=3)
    run(ingest, VNE, clock, fake("--exit", 3, "--requests", 2, needs_account=True), tmp_path)
    clock.advance(minutes=30)

    report = status.collect(ingest, SOURCES, now=clock())

    [acc] = report.accounts
    assert (acc.hourly_budget, acc.fallback_until) == (3, T0 + timedelta(hours=1))
    assert {s.source_id: s.requests_24h for s in report.sources}[VNE.id] == 2
    text = status.render(report)
    assert "requests_this_hour=2/3" in text and "fallback budget until" in text
    assert "requests_24h=2" in text


# --- the status command in the ops container: the accepted sources copy ---------------
#
# ops runs with OBSERVE_SOURCES_FILE naming cron sync's accepted copy, and --live-sources
# the mounted config/sources.yaml an operator edits.


@pytest.fixture
def sources_files(tmp_path, migrated_db, monkeypatch):
    """The accepted copy (the repo's sources.yaml) as the default, and a live file."""
    monkeypatch.setenv("DATABASE_INGEST_URL", migrated_db["admin_url"])
    accepted = tmp_path / "sources.active.yaml"
    accepted.write_text((REPO_ROOT / "config" / "sources.yaml").read_text("utf-8"), "utf-8")
    monkeypatch.setenv("OBSERVE_SOURCES_FILE", str(accepted))
    live = tmp_path / "sources.yaml"
    live.write_text(accepted.read_text("utf-8"), "utf-8")
    return SimpleNamespace(accepted=accepted, live=live)


def status_output(sources_files, capsys) -> list[str]:
    assert status.main(["--live-sources", str(sources_files.live)]) == 0
    return capsys.readouterr().out.splitlines()


def test_status_reads_the_accepted_copy_and_says_nothing_when_the_live_file_matches(
    ingest, sources_files, capsys
):
    lines = status_output(sources_files, capsys)

    assert lines[0].startswith("observe ingestion status at ")
    assert any(VNE.id in line for line in lines)


def test_status_says_at_the_top_when_the_live_file_differs_from_the_accepted_copy(
    ingest, sources_files, capsys
):
    edited = sources_files.live.read_text("utf-8").replace("interval_minutes: 20", "interval_minutes: 25", 1)
    sources_files.live.write_text(edited, "utf-8")

    lines = status_output(sources_files, capsys)

    assert "differs from the accepted copy" in lines[0]
    assert str(sources_files.live) in lines[0]


def test_a_broken_live_file_does_not_break_status_and_is_named_at_the_top(ingest, sources_files, capsys):
    sources_files.live.write_text("sources:\n  - id: [unclosed\n", "utf-8")

    lines = status_output(sources_files, capsys)

    assert "does not load" in lines[0] and "not valid YAML" in lines[0]
    assert any(VNE.id in line for line in lines)  # still the accepted copy's sources


def test_before_the_first_cron_sync_status_reads_the_live_file_and_says_so(ingest, sources_files, capsys):
    # The dev stack's `make up` doesn't start the scheduler, so there may be no copy yet.
    sources_files.accepted.unlink()

    lines = status_output(sources_files, capsys)

    assert "no accepted copy" in lines[0] and str(sources_files.live) in lines[0]
    assert any(VNE.id in line for line in lines)
