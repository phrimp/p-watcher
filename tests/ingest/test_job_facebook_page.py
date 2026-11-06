"""Seam 2 (ingestion spec, Testing Decisions) for facebook_page sources: the job runner
with a leased Facebook account, driven by the fake scraper program replaying scraper
output built from the recorded page timelines (``facebook_captures``), and a fake clock.

No test here talks to Facebook: the recorded cookies are expired, and the scraper
program under test is always the fake one, except where the job must stop before
running any scraper at all.
"""

from __future__ import annotations

import json
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import accounts, registry
from observe.ingest.job import ScraperSpec, run_job

from facebook_captures import raw_items, write_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
VTV24 = registry.get_source(SOURCES, "fb.tintucvtv24")  # interval 10, hot 5
SGCT1 = registry.get_source(SOURCES, "fb.sgct1")
FAKE_SCRAPER = Path(__file__).with_name("fake_scraper.py")
T0 = datetime(2026, 11, 4, 7, 27, 20, tzinfo=timezone.utc)  # the captures' write time
# The newest post's creation time in the VTV24 capture, as the scraper writes its cursor.
VTV24_NEWEST = "2026-11-04T07:00:51Z"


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
        "TRUNCATE ingest.comment_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs, ingest.source_state, ingest.account_leases, ingest.accounts"
        " RESTART IDENTITY CASCADE"
    )


@pytest.fixture
def clock():
    return FakeClock(T0)


@pytest.fixture
def account(ingest, tmp_path):
    cookie = tmp_path / "facebook-a.cookies.json"
    cookie.write_text("[]")
    return accounts.register(ingest, "facebook_page", "facebook-a", str(cookie), hourly_budget=40), cookie


def fake(*args: object) -> ScraperSpec:
    return ScraperSpec(
        command=(sys.executable, str(FAKE_SCRAPER), *map(str, args)),
        needs_account=True,
        timeout_seconds=20,
    )


def vtv24_output(tmp_path: Path, **cursor: object) -> Path:
    items = raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path)
    return write_output(tmp_path / "vtv24.jsonl", items, **cursor)


def fetch_runs(conn):
    cur = conn.execute(
        "SELECT exit_code, outcome, items_seen, items_new, items_invalid, error"
        " FROM ingest.fetch_runs ORDER BY id"
    )
    return [dict(zip([c.name for c in cur.description], r)) for r in cur.fetchall()]


def account_row(conn, account_id):
    cur = conn.execute(
        "SELECT state, requests_this_hour, last_ok_at FROM ingest.accounts WHERE id = %s",
        (account_id,),
    )
    return dict(zip([c.name for c in cur.description], cur.fetchone()))


def stored_cursor(conn, source_id):
    return conn.execute(
        "SELECT cursor FROM ingest.source_state WHERE source_id = %s", (source_id,)
    ).fetchone()[0]


def test_page_job_leases_the_account_ingests_the_timeline_and_keeps_its_cursor(
    ingest, account, clock, tmp_path
):
    account_id, cookie = account
    record = tmp_path / "args.json"

    result = run_job(
        ingest, VTV24, clock=clock, lock_dir=tmp_path,
        scraper=fake("--replay", vtv24_output(tmp_path, cursor=VTV24_NEWEST), "--requests", 4,
                     "--record", record),
    )

    assert result.outcome == "ok"
    assert fetch_runs(ingest) == [{
        "exit_code": 0, "outcome": "ok", "items_seen": 15, "items_new": 15, "items_invalid": 0,
        "error": None,
    }]
    seen = json.loads(record.read_text())
    assert (seen["ref"], seen["cursor"], seen["credentials"], seen["request_budget"]) == (
        "tintucvtv24", None, str(cookie), "40",
    )
    assert account_row(ingest, account_id) == {"state": "active", "requests_this_hour": 4, "last_ok_at": T0}
    assert stored_cursor(ingest, VTV24.id) == VTV24_NEWEST

    clock.advance(minutes=10)
    run_job(ingest, VTV24, clock=clock, lock_dir=tmp_path,
            scraper=fake("--replay", vtv24_output(tmp_path), "--requests", 2, "--record", record))
    assert json.loads(record.read_text())["cursor"] == VTV24_NEWEST
    assert fetch_runs(ingest)[-1]["items_new"] == 0
    assert account_row(ingest, account_id)["requests_this_hour"] == 6


def test_expired_session_marks_the_account_dead_and_keeps_the_posts_read_before_it(
    ingest, account, clock, tmp_path
):
    account_id, _ = account
    local = corpus.require_local()
    output = write_output(
        tmp_path / "sgct1.jsonl", raw_items(local.fixture("facebook_page-sgct1-20261104").path)
    )

    # Facebook logs the session out after the scraper has written 5 posts.
    result = run_job(ingest, SGCT1, clock=clock, lock_dir=tmp_path,
                     scraper=fake("--replay", output, "--lines", 5, "--exit", 2, "--requests", 3))

    assert result.outcome == "partial"
    [run] = fetch_runs(ingest)
    assert (run["exit_code"], run["items_new"], "session expired" in run["error"]) == (2, 5, True)
    assert account_row(ingest, account_id)["state"] == "dead"
    assert stored_cursor(ingest, SGCT1.id) is None

    clock.advance(minutes=15)  # interval 10 + 5 minutes' backoff for the failed run
    again =run_job(ingest, SGCT1, clock=clock, lock_dir=tmp_path,
                    scraper=fake("--replay", output, "--requests", 1))
    assert again.outcome == "skipped_no_account"


def test_rate_limited_scraper_cools_the_account_down(ingest, account, clock, tmp_path):
    account_id, _ = account

    result = run_job(ingest, VTV24, clock=clock, lock_dir=tmp_path,
                     scraper=fake("--exit", 3, "--requests", 2))

    assert (result.outcome, fetch_runs(ingest)[0]["exit_code"]) == ("failed", 3)
    assert account_row(ingest, account_id)["state"] == "cooling"


def test_facebook_page_sources_run_their_scraper_only_with_a_leased_account(ingest, clock, tmp_path):
    # No account registered: the job must stop before starting the real scraper program
    # (which would call Facebook), and record the skip.
    result = run_job(ingest, VTV24, clock=clock, lock_dir=tmp_path)

    assert result.outcome == "skipped_no_account"
    assert fetch_runs(ingest)[0]["outcome"] == "skipped_no_account"


def test_real_scraper_with_a_missing_cookie_file_fails_before_any_request(ingest, clock, tmp_path):
    # The real scraper program: the cookie file is read before anything is sent, so
    # this makes no network call. It reports zero requests and exit 1 (error).
    account_id = accounts.register(
        ingest, "facebook_page", "facebook-gone", str(tmp_path / "missing.cookies.json"), 40
    )

    result = run_job(ingest, VTV24, clock=clock, lock_dir=tmp_path)

    assert result.outcome == "failed"
    [run] = fetch_runs(ingest)
    assert run["exit_code"] == 1
    assert "cannot load cookies" in run["error"] and "missing.cookies.json" in run["error"]
    assert account_row(ingest, account_id) == {"state": "active", "requests_this_hour": 0, "last_ok_at": None}
