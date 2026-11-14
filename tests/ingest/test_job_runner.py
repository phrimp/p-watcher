"""Seam 2 (ingestion spec, Testing Decisions): the job runner, driven by a fake scraper
program that replays scraper output built from the committed RSS recordings, and a
fake clock, against a migrated database.

What a caller can see is checked: the job's result, fetch-run records, source state,
inbox rows and the account pool's rows. Expected counts come from the recordings
(vnexpress 2026-11-06: 60 items; tuoitre: 50 items), checked by hand in seam 1.
"""

from __future__ import annotations

import dataclasses
import http.server
import json
import sys
import threading
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import accounts, registry, scraper_output
from observe.ingest.job import ScraperSpec, run_job
from observe.ingest.job import main as job_main
from observe.ingest.replay import main as replay_main
from observe.ingest.status import main as status_main
from observe.ingest.platforms import rss

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
VNE = registry.get_source(SOURCES, "rss.vnexpress.thoi-su")  # interval 20, hot 10
TUOITRE = registry.get_source(SOURCES, "rss.tuoitre.thoi-su")
# The newest item's link in the vnexpress recording, copied by hand from the XML.
VNE_FIRST_URL = (
    "https://vnexpress.net/tong-bi-thu-chu-tich-nuoc-chuan-bi-co-so-nghien-cuu-sua-doi-"
    "tong-the-hien-phap-5141435.html"
)
FAKE_SCRAPER = Path(__file__).with_name("fake_scraper.py")
T0 = datetime(2026, 11, 6, 3, 56, 46, tzinfo=timezone.utc)  # the recordings' capture time
T0_MINUTE = T0.replace(second=0)  # next due times count from the start of the minute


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
        " ingest.fetch_runs, ingest.source_state, ingest.account_leases, ingest.accounts"
        " RESTART IDENTITY CASCADE"
    )


@pytest.fixture
def clock():
    return FakeClock(T0)


@pytest.fixture
def recorded(tmp_path):
    """Scraper output files the RSS scraper writes for the recorded feed bodies."""
    def build(fixture_id: str, cursor: object = scraper_output._KEEP) -> Path:
        body = corpus.committed().fixture(fixture_id).path.read_bytes()
        path = tmp_path / f"{fixture_id}.jsonl"
        if cursor is scraper_output._KEEP:
            scraper_output.write(path, rss.split_feed(body))
        else:
            scraper_output.write(path, rss.split_feed(body), cursor=cursor)
        return path
    return build


def fake(*args: object, needs_account: bool = False, timeout: float = 20,
         account_pool: str | None = None) -> ScraperSpec:
    return ScraperSpec(
        command=(sys.executable, str(FAKE_SCRAPER), *map(str, args)),
        needs_account=needs_account,
        timeout_seconds=timeout,
        account_pool=account_pool,
    )


def job(conn, source, clock, scraper, lock_dir, **kw):
    return run_job(conn, source, clock=clock, scraper=scraper, lock_dir=lock_dir, **kw)


def fetch_runs(conn):
    cur = conn.execute(
        "SELECT source_id, started_at, finished_at, exit_code, outcome, items_seen, items_new,"
        " items_versioned, items_invalid, error FROM ingest.fetch_runs ORDER BY id"
    )
    names = [c.name for c in cur.description]
    return [dict(zip(names, r)) for r in cur.fetchall()]


def state(conn, source_id):
    cur = conn.execute(
        "SELECT next_due_at, cursor, last_run_at, last_success_at, consecutive_failures"
        " FROM ingest.source_state WHERE source_id = %s",
        (source_id,),
    )
    row = cur.fetchone()
    return None if row is None else dict(zip([c.name for c in cur.description], row))


def inbox_count(conn, source_id):
    return conn.execute(
        "SELECT count(*) FROM ingest.raw_items WHERE source_id = %s", (source_id,)
    ).fetchone()[0]


# --- due source, scraper ok -------------------------------------------------------


def test_due_source_runs_scraper_and_ingests_its_output(ingest, clock, recorded, tmp_path):
    result = job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106")), tmp_path)

    assert result.outcome == "ok"
    assert fetch_runs(ingest) == [{
        "source_id": VNE.id, "started_at": T0, "finished_at": T0, "exit_code": 0,
        "outcome": "ok", "items_seen": 60, "items_new": 60, "items_versioned": 0,
        "items_invalid": 0, "error": None,
    }]
    assert inbox_count(ingest, VNE.id) == 60
    assert state(ingest, VNE.id) == {
        "next_due_at": T0_MINUTE + timedelta(minutes=20), "cursor": None, "last_run_at": T0,
        "last_success_at": T0, "consecutive_failures": 0,
    }


def test_source_that_is_not_due_leaves_no_record_and_runs_no_scraper(
    ingest, clock, recorded, tmp_path
):
    replay = recorded("rss-vnexpress-20261106")
    job(ingest, VNE, clock, fake("--replay", replay), tmp_path)
    clock.advance(minutes=19)
    record = tmp_path / "args.json"

    result = job(ingest, VNE, clock, fake("--replay", replay, "--record", record), tmp_path)

    assert result.outcome is None
    assert not record.exists()
    assert len(fetch_runs(ingest)) == 1
    clock.advance(minutes=1)
    assert job(ingest, VNE, clock, fake("--replay", replay), tmp_path).outcome == "ok"
    assert [r["items_new"] for r in fetch_runs(ingest)] == [60, 0]


def test_hot_source_is_due_again_after_its_hot_interval(ingest, admin_conn, clock, recorded, tmp_path):
    replay = recorded("rss-vnexpress-20261106")
    job(ingest, VNE, clock, fake("--replay", replay), tmp_path)  # creates the state row
    admin_conn.execute(
        "UPDATE ingest.source_state SET next_due_at = %s, hot_until = %s WHERE source_id = %s",
        (T0, T0 + timedelta(hours=2), VNE.id),
    )

    job(ingest, VNE, clock, fake("--replay", replay), tmp_path)

    assert state(ingest, VNE.id)["next_due_at"] == T0_MINUTE + timedelta(minutes=10)


def test_scraper_gets_the_contract_arguments_and_no_database_credentials(
    ingest, clock, recorded, tmp_path, monkeypatch
):
    monkeypatch.setenv("DATABASE_INGEST_URL", "postgres://must-not-leak")
    record = tmp_path / "args.json"

    job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106"), "--record", record), tmp_path)

    assert json.loads(record.read_text()) == {
        "ref": "https://vnexpress.net/rss/thoi-su.rss", "cursor": None, "credentials": None,
        "database_env": [], "request_budget": None,
    }


def test_a_list_reference_reaches_the_scraper_as_one_ref_each_and_options_as_json(ingest, clock, tmp_path):
    # docs/specs/threads.md: a search source's queries, a trending source's options.
    search = registry.parse_sources(
        "sources:\n  - {id: threads.search, platform: threads_search, ref: ['recent:kẹt xe', 'tag:saigon'],"
        " interval_minutes: 30, enabled: true, trust: unknown}\n"
        "  - {id: threads.trending, platform: threads_trending, ref: VN,"
        " options: {always_tags: [saigon], trending_tags: 2}, interval_minutes: 60, enabled: true, trust: unknown}\n"
    )
    seen = []
    for source in search:
        record = tmp_path / f"{source.id}.json"
        job(ingest, source, clock, fake("--record", record), tmp_path)
        seen.append(json.loads(record.read_text()))

    assert (seen[0]["ref"], "options" in seen[0]) == (["recent:kẹt xe", "tag:saigon"], False)
    assert (seen[1]["ref"], seen[1]["options"]) == ("VN", {"always_tags": ["saigon"], "trending_tags": 2})


def test_cursor_from_the_output_is_stored_and_passed_to_the_next_run(ingest, clock, recorded, tmp_path):
    # A cursor is opaque to the job; use a real value from the recording (its newest item's link).
    cursor = VNE_FIRST_URL
    job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106", cursor=cursor)), tmp_path)
    assert state(ingest, VNE.id)["cursor"] == cursor

    clock.advance(minutes=20)
    record = tmp_path / "args.json"
    job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106"), "--record", record), tmp_path)

    assert json.loads(record.read_text())["cursor"] == cursor
    assert state(ingest, VNE.id)["cursor"] == cursor  # no cursor line keeps it


# --- lock ---------------------------------------------------------------------------


def test_tick_while_the_previous_job_still_runs_is_skipped_locked(
    ingest, role_conn, clock, recorded, tmp_path
):
    release = tmp_path / "release"
    replay = recorded("rss-vnexpress-20261106")
    first: dict = {}
    other = role_conn("ingest_writer")

    def slow_job():
        first["result"] = job(other, VNE, clock, fake("--replay", replay, "--wait-for", release), tmp_path)

    thread = threading.Thread(target=slow_job)
    thread.start()
    try:
        wait_until(lambda: len(fetch_runs(ingest)) == 1)
        second = job(ingest, VNE, clock, fake("--replay", replay), tmp_path)
    finally:
        release.touch()
        thread.join(timeout=30)

    assert second.outcome == "skipped_locked"
    assert first["result"].outcome == "ok"
    runs = fetch_runs(ingest)
    assert [(r["outcome"], r["items_seen"]) for r in runs] == [("ok", 60), ("skipped_locked", 0)]


def wait_until(condition, seconds: float = 20) -> None:
    deadline = time.monotonic() + seconds
    while not condition():
        if time.monotonic() > deadline:
            raise AssertionError("condition not reached")
        time.sleep(0.02)


# --- exit codes, failures, backoff -----------------------------------------------


def test_source_unavailable_fails_the_run_and_backs_off(ingest, clock, tmp_path):
    # The RSS scraper's exit for an empty body: no items, exit 4.
    empty = tmp_path / "empty.jsonl"
    empty.write_text("")

    result = job(ingest, VNE, clock, fake("--replay", empty, "--exit", 4), tmp_path)

    assert result.outcome == "failed"
    run = fetch_runs(ingest)[0]
    assert (run["outcome"], run["exit_code"], run["items_seen"]) == ("failed", 4, 0)
    assert "source unavailable" in run["error"]
    assert state(ingest, VNE.id) == {
        "next_due_at": T0_MINUTE + timedelta(minutes=20 + 5), "cursor": None, "last_run_at": T0,
        "last_success_at": None, "consecutive_failures": 1,
    }


def test_failures_in_a_row_grow_the_backoff_and_a_success_resets_it(ingest, clock, recorded, tmp_path):
    clock.now = T0_MINUTE  # on the minute, so each wait is exactly the interval plus backoff
    due = []
    for _ in range(3):
        job(ingest, VNE, clock, fake("--exit", 1), tmp_path)
        next_due = state(ingest, VNE.id)["next_due_at"]
        due.append(next_due - clock.now)
        clock.now = next_due
    assert due == [timedelta(minutes=25), timedelta(minutes=30), timedelta(minutes=40)]
    assert state(ingest, VNE.id)["consecutive_failures"] == 3

    job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106")), tmp_path)

    st = state(ingest, VNE.id)
    assert (st["consecutive_failures"], st["last_success_at"]) == (0, clock.now)
    assert st["next_due_at"] == clock.now + timedelta(minutes=20)


def test_items_written_before_a_crash_are_ingested_as_a_partial_run(ingest, clock, recorded, tmp_path):
    result = job(
        ingest, TUOITRE, clock,
        fake("--replay", recorded("rss-tuoitre-20261106"), "--lines", 7, "--exit", 1), tmp_path,
    )

    assert result.outcome == "partial"
    run = fetch_runs(ingest)[0]
    assert (run["exit_code"], run["items_seen"], run["items_new"]) == (1, 7, 7)
    assert inbox_count(ingest, TUOITRE.id) == 7
    assert state(ingest, TUOITRE.id)["consecutive_failures"] == 1


def test_scraper_past_its_time_limit_is_killed_and_the_run_recorded(ingest, clock, recorded, tmp_path):
    started = time.monotonic()

    job(
        ingest, VNE, clock,
        fake("--replay", recorded("rss-vnexpress-20261106"), "--lines", 5, "--sleep", 60, timeout=1),
        tmp_path,
    )

    assert time.monotonic() - started < 15
    run = fetch_runs(ingest)[0]
    assert (run["outcome"], run["exit_code"], run["items_new"]) == ("partial", None, 5)
    assert "timed out" in run["error"]
    assert state(ingest, VNE.id)["consecutive_failures"] == 1


def test_scraper_timeout_without_output_is_a_failed_run(ingest, clock, tmp_path):
    result = job(ingest, VNE, clock, fake("--sleep", 60, timeout=1), tmp_path)

    assert result.outcome == "failed"
    assert fetch_runs(ingest)[0]["items_seen"] == 0


# --- account pool -------------------------------------------------------------------
# The pool is platform-agnostic; these jobs run the RSS source as if its platform
# needed a login, so the replayed output stays a real recording. Accounts are leased
# for platform "rss" accordingly.


def account_row(conn, account_id):
    cur = conn.execute(
        "SELECT state, cooling_until, requests_this_hour, hour_window_start, last_ok_at,"
        " consecutive_errors FROM ingest.accounts WHERE id = %s",
        (account_id,),
    )
    return dict(zip([c.name for c in cur.description], cur.fetchone()))


def open_leases(conn):
    return conn.execute(
        "SELECT count(*) FROM ingest.account_leases WHERE released_at IS NULL"
    ).fetchone()[0]


@pytest.fixture
def account(ingest, tmp_path):
    cookie = tmp_path / "cookies-a.json"
    cookie.write_text("[]")
    return accounts.register(ingest, "rss", "account-a", str(cookie), hourly_budget=10), cookie


def test_job_leases_an_account_and_reports_requests_used(ingest, account, clock, recorded, tmp_path):
    account_id, cookie = account
    record = tmp_path / "args.json"

    result = job(
        ingest, VNE, clock,
        fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 3, "--record", record,
             needs_account=True),
        tmp_path,
    )

    assert result.outcome == "ok"
    seen = json.loads(record.read_text())
    assert (seen["credentials"], seen["request_budget"]) == (str(cookie), "10")
    assert account_row(ingest, account_id) == {
        "state": "active", "cooling_until": None, "requests_this_hour": 3,
        "hour_window_start": T0, "last_ok_at": T0, "consecutive_errors": 0,
    }
    assert open_leases(ingest) == 0


def test_no_account_within_budget_skips_the_job_until_the_hour_window_ends(
    ingest, account, clock, recorded, tmp_path
):
    account_id, _ = account
    replay = recorded("rss-vnexpress-20261106")
    job(ingest, VNE, clock, fake("--replay", replay, "--requests", 10, needs_account=True), tmp_path)
    clock.advance(minutes=20)
    record = tmp_path / "args.json"

    result = job(ingest, VNE, clock, fake("--replay", replay, "--record", record, needs_account=True), tmp_path)

    assert result.outcome == "skipped_no_account"
    assert not record.exists()
    assert fetch_runs(ingest)[-1]["outcome"] == "skipped_no_account"
    st = state(ingest, VNE.id)
    assert (st["consecutive_failures"], st["next_due_at"]) == (0, T0_MINUTE + timedelta(minutes=40))

    clock.advance(minutes=40)  # one hour after the window opened
    again = job(ingest, VNE, clock, fake("--replay", replay, "--requests", 1, needs_account=True), tmp_path)
    assert again.outcome == "ok"
    assert account_row(ingest, account_id)["requests_this_hour"] == 1


def test_scraper_that_does_not_report_requests_spends_the_whole_budget(
    ingest, account, clock, recorded, tmp_path
):
    account_id, _ = account
    job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106"), needs_account=True), tmp_path)

    assert account_row(ingest, account_id)["requests_this_hour"] == 10


def test_expired_session_marks_the_account_dead_and_fails_the_run(ingest, account, clock, tmp_path):
    account_id, _ = account

    result = job(ingest, VNE, clock, fake("--exit", 2, "--requests", 1, needs_account=True), tmp_path)

    assert result.outcome == "failed"
    run = fetch_runs(ingest)[0]
    assert (run["exit_code"], "session expired" in run["error"]) == (2, True)
    assert account_row(ingest, account_id)["state"] == "dead"
    assert open_leases(ingest) == 0
    clock.advance(days=1)
    assert job(ingest, VNE, clock, fake("--exit", 0, needs_account=True), tmp_path).outcome == (
        "skipped_no_account"
    )


def test_rate_limited_account_cools_down_then_is_leased_again(ingest, account, clock, recorded, tmp_path):
    account_id, _ = account

    job(ingest, VNE, clock, fake("--exit", 3, "--requests", 1, needs_account=True), tmp_path)

    row = account_row(ingest, account_id)
    assert (row["state"], row["cooling_until"]) == ("cooling", T0 + timedelta(hours=1))
    clock.now = state(ingest, VNE.id)["next_due_at"]  # 25 minutes: still cooling
    assert job(ingest, VNE, clock, fake(needs_account=True), tmp_path).outcome == "skipped_no_account"
    clock.now = T0 + timedelta(hours=1)
    result = job(
        ingest, VNE, clock,
        fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 1, needs_account=True), tmp_path,
    )
    assert result.outcome == "ok"
    assert account_row(ingest, account_id)["state"] == "active"


def test_sources_whose_scraper_names_an_account_pool_share_its_budget_and_its_cooling(
    ingest, clock, recorded, tmp_path
):
    # The Threads egress identity (docs/research/threads-integration.md B.4): every Threads
    # source leases the one "threads" account, whatever its own platform.
    egress = tmp_path / "egress.json"
    egress.write_text('{"egress": "direct"}')
    account_id = accounts.register(ingest, "threads", "egress-default", str(egress), hourly_budget=4)
    record = tmp_path / "args.json"

    first = job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 3,
                                         needs_account=True, account_pool="threads"), tmp_path)
    second = job(ingest, TUOITRE, clock, fake("--record", record, "--exit", 3, "--requests", 1,
                                              needs_account=True, account_pool="threads"), tmp_path)

    assert first.outcome == "ok"
    seen = json.loads(record.read_text())
    assert (seen["credentials"], seen["request_budget"]) == (str(egress), "1")  # what the first left
    assert second.outcome == "failed"
    row = account_row(ingest, account_id)
    assert (row["state"], row["cooling_until"], row["requests_this_hour"]) == ("cooling", T0 + timedelta(hours=1), 4)
    # A block on one source pauses the others.
    clock.advance(minutes=30)
    paused = job(ingest, VNE, clock, fake(needs_account=True, account_pool="threads"), tmp_path)
    assert paused.outcome == "skipped_no_account" and "no threads account" in paused.error


@pytest.fixture
def account_with_fallback(ingest, tmp_path):
    cookie = tmp_path / "cookies-f.json"
    cookie.write_text("[]")
    return accounts.register(
        ingest, "rss", "account-f", str(cookie), hourly_budget=10, fallback_hourly_budget=3
    )


def test_a_warned_account_drops_to_its_fallback_budget_for_an_hour_then_returns(
    ingest, account_with_fallback, clock, recorded, tmp_path
):
    account_id = account_with_fallback
    replay = recorded("rss-vnexpress-20261106")

    job(ingest, VNE, clock, fake("--exit", 3, "--requests", 1, needs_account=True), tmp_path)

    row = account_row(ingest, account_id)
    assert (row["state"], row["cooling_until"]) == ("active", None)  # no pause, a smaller budget
    assert fallback_until(ingest, account_id) == T0 + timedelta(hours=1)
    clock.now = state(ingest, VNE.id)["next_due_at"]
    record = tmp_path / "args.json"
    job(ingest, VNE, clock, fake("--replay", replay, "--requests", 1, "--record", record,
                                 needs_account=True), tmp_path)
    assert json.loads(record.read_text())["request_budget"] == "2"  # fallback 3, 1 used

    clock.now = T0 + timedelta(hours=1)  # fallback hour and budget window both over
    clock.now = max(clock.now, state(ingest, VNE.id)["next_due_at"])
    job(ingest, VNE, clock, fake("--replay", replay, "--requests", 1, "--record", record,
                                 needs_account=True), tmp_path)
    assert json.loads(record.read_text())["request_budget"] == "10"


def test_a_warning_while_on_the_fallback_budget_cools_the_account_down(
    ingest, account_with_fallback, clock, tmp_path
):
    account_id = account_with_fallback
    job(ingest, VNE, clock, fake("--exit", 3, "--requests", 1, needs_account=True), tmp_path)
    clock.now = state(ingest, VNE.id)["next_due_at"]
    warned_again = clock.now

    job(ingest, VNE, clock, fake("--exit", 3, "--requests", 1, needs_account=True), tmp_path)

    row = account_row(ingest, account_id)
    assert (row["state"], row["cooling_until"]) == ("cooling", warned_again + timedelta(hours=1))
    # After the pause it comes back on the fallback budget for another hour.
    assert fallback_until(ingest, account_id) == warned_again + timedelta(hours=2)


def test_a_fallback_budget_must_be_below_the_normal_budget(ingest, tmp_path):
    with pytest.raises(ValueError, match="below"):
        accounts.register(ingest, "rss", "account-x", str(tmp_path / "c.json"),
                          hourly_budget=10, fallback_hourly_budget=10)


def test_each_run_records_the_requests_it_made(ingest, account, clock, recorded, tmp_path):
    job(ingest, VNE, clock,
        fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 3, needs_account=True),
        tmp_path)

    assert ingest.execute("SELECT requests_used FROM ingest.fetch_runs").fetchone()[0] == 3


def test_a_job_waits_for_an_account_another_job_is_using(ingest, account, clock, recorded, tmp_path):
    # One account, several sources due on the same tick: seen live on 2026-11-10, all but
    # one were skipped although the account had budget left.
    other = accounts.lease(ingest, "rss", "rss.other", now=clock(), duration=timedelta(minutes=5))
    waits = []

    def sleep(seconds):
        waits.append(seconds)
        clock.advance(seconds=seconds)
        if len(waits) == 2:  # the other job finishes
            accounts.report(ingest, other, "ok", 1, now=clock())

    result = job(ingest, VNE, clock,
                 fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 1, needs_account=True),
                 tmp_path, lease_wait=timedelta(minutes=3), sleep=sleep)

    assert result.outcome == "ok"
    assert len(waits) == 2


def test_a_job_waits_while_another_job_is_in_the_middle_of_leasing_the_account(
    ingest, account, role_conn, clock, recorded, tmp_path
):
    # Seen live on 2026-11-10: jobs starting on the same tick found the account row locked
    # by a lease being taken, saw no lease yet, and gave up at once.
    account_id, _ = account
    other = role_conn("ingest_writer")
    other.execute("BEGIN")
    other.execute("SELECT id FROM ingest.accounts WHERE id = %s FOR UPDATE", (account_id,))
    waits = []

    def sleep(seconds):
        waits.append(seconds)
        clock.advance(seconds=seconds)
        other.execute("ROLLBACK")

    result = job(ingest, VNE, clock,
                 fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 1, needs_account=True),
                 tmp_path, lease_wait=timedelta(minutes=3), sleep=sleep)

    assert (result.outcome, len(waits)) == ("ok", 1)


def test_a_job_stops_waiting_for_a_busy_account_after_the_wait_limit(ingest, account, clock, tmp_path):
    accounts.lease(ingest, "rss", "rss.other", now=clock(), duration=timedelta(minutes=10))

    def sleep(seconds):
        clock.advance(seconds=seconds)

    result = job(ingest, VNE, clock, fake(needs_account=True), tmp_path,
                 lease_wait=timedelta(minutes=3), sleep=sleep)

    assert result.outcome == "skipped_no_account"
    assert clock() - T0 >= timedelta(minutes=3)


def test_a_job_does_not_wait_for_an_account_that_is_out_of_budget(
    ingest, account, clock, recorded, tmp_path
):
    job(ingest, VNE, clock, fake("--replay", recorded("rss-vnexpress-20261106"), "--requests", 10,
                                 needs_account=True), tmp_path)
    clock.now = state(ingest, VNE.id)["next_due_at"]

    def sleep(seconds):
        raise AssertionError("waited although no other job holds the account")

    result = job(ingest, VNE, clock, fake(needs_account=True), tmp_path,
                 lease_wait=timedelta(minutes=3), sleep=sleep)

    assert result.outcome == "skipped_no_account"


def fallback_until(conn, account_id):
    return conn.execute(
        "SELECT fallback_until FROM ingest.accounts WHERE id = %s", (account_id,)
    ).fetchone()[0]


def test_repeated_errors_cool_the_account_down(ingest, account, clock, tmp_path):
    account_id, _ = account
    for _ in range(3):
        job(ingest, VNE, clock, fake("--exit", 1, "--requests", 1, needs_account=True), tmp_path)
        clock.now = state(ingest, VNE.id)["next_due_at"]
        assert account_row(ingest, account_id)["state"] in ("active", "cooling")

    row = account_row(ingest, account_id)
    assert row["state"] == "cooling"
    assert row["cooling_until"] > T0


def test_parallel_leases_never_share_an_account(ingest, role_conn, tmp_path):
    for n in range(3):
        accounts.register(ingest, "rss", f"account-{n}", str(tmp_path / f"cookies-{n}.json"), 10)
    workers = 8
    conns = [role_conn("ingest_writer") for _ in range(workers)]
    barrier = threading.Barrier(workers)
    got: list = [None] * workers
    errors: list = []

    def take(i):
        try:
            barrier.wait()
            got[i] = accounts.lease(conns[i], "rss", f"source-{i}", now=T0, duration=timedelta(minutes=5))
        except Exception as exc:  # surfaced by the assertion below
            errors.append(exc)

    threads = [threading.Thread(target=take, args=(i,)) for i in range(workers)]
    for t in threads:
        t.start()
    for t in threads:
        t.join(timeout=30)

    assert errors == []
    leased = [lease.account_id for lease in got if lease is not None]
    assert len(leased) == 3
    assert len(set(leased)) == 3
    assert open_leases(ingest) == 3


def test_lease_left_open_by_a_dead_job_is_reclaimed_after_it_expires(ingest, account, tmp_path):
    account_id, _ = account
    stale = accounts.lease(ingest, "rss", VNE.id, now=T0, duration=timedelta(minutes=5))
    assert stale is not None
    assert accounts.lease(ingest, "rss", TUOITRE.id, now=T0 + timedelta(minutes=4),
                          duration=timedelta(minutes=5)) is None

    fresh = accounts.lease(ingest, "rss", TUOITRE.id, now=T0 + timedelta(minutes=6),
                           duration=timedelta(minutes=5))

    assert fresh is not None and fresh.account_id == account_id
    assert open_leases(ingest) == 1


# --- the real RSS scraper program ---------------------------------------------------
# The shipped scraper (observe.ingest.scrapers.rss) fetches from a local HTTP server that
# serves the recorded feed body, so no test touches the network.


@pytest.fixture
def feed_server():
    """A localhost server answering every GET with the (status, body) set by the test."""
    reply = {"status": 200, "body": b""}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(reply["status"])
            self.send_header("Content-Type", "application/rss+xml")
            self.send_header("Content-Length", str(len(reply["body"])))
            self.end_headers()
            self.wfile.write(reply["body"])

        def log_message(self, *args):  # keep pytest output clean
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield reply, f"http://127.0.0.1:{server.server_port}/rss/thoi-su.rss"
    server.shutdown()
    server.server_close()


def local(source, url):
    return dataclasses.replace(source, ref=url)


def test_rss_scraper_program_fetches_the_feed_and_the_job_ingests_it(ingest, clock, feed_server, tmp_path):
    reply, url = feed_server
    reply["body"] = corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes()

    result = run_job(ingest, local(VNE, url), clock=clock, lock_dir=tmp_path)

    assert result.outcome == "ok"
    run = fetch_runs(ingest)[0]
    assert (run["exit_code"], run["items_seen"], run["items_new"], run["items_invalid"]) == (0, 60, 60, 0)


def test_rss_scraper_program_reports_an_empty_body_as_source_unavailable(
    ingest, clock, feed_server, tmp_path
):
    reply, url = feed_server
    reply["body"] = b""

    result = run_job(ingest, local(VNE, url), clock=clock, lock_dir=tmp_path)

    assert (result.outcome, result.exit_code) == ("failed", 4)
    assert "source unavailable" in fetch_runs(ingest)[0]["error"]


def test_rss_scraper_program_reports_http_429_as_rate_limited(ingest, clock, feed_server, tmp_path):
    reply, url = feed_server
    reply["status"] = 429

    result = run_job(ingest, local(VNE, url), clock=clock, lock_dir=tmp_path)

    assert (result.outcome, result.exit_code) == ("failed", 3)


@pytest.mark.parametrize(
    ("command", "args"),
    [
        (job_main, ["rss.vnexpress.thoi-su"]),
        (status_main, []),
        (replay_main, ["--source", "rss.vnexpress.thoi-su", "--since", "2026-01-01"]),
    ],
    ids=["observe-job", "observe-status", "observe-replay"],
)
def test_commands_take_their_database_url_from_the_environment_never_from_an_env_file(
    command, args, tmp_path, monkeypatch, capsys
):
    # Compose sets the environment per service; a .env beside the file must change nothing.
    monkeypatch.delenv("DATABASE_INGEST_URL", raising=False)
    sources = tmp_path / "sources.yaml"
    sources.write_text((REPO_ROOT / "config" / "sources.yaml").read_text("utf-8"), "utf-8")
    (tmp_path / ".env").write_text("DATABASE_INGEST_URL=postgres://nobody@nowhere.invalid/x\n", "utf-8")

    assert command([*args, "--sources", str(sources)]) == 1

    assert "DATABASE_INGEST_URL is not set" in capsys.readouterr().err
