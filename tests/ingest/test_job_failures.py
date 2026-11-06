"""Seam 2 (ingestion spec, Testing Decisions): how the job runner treats failure and
schedules the next run, with the fake scraper replaying the committed RSS and page
recordings (altered where a test needs a malformed value) and a fake clock.
"""

from __future__ import annotations

import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import accounts, alerts, registry, scraper_output
from observe.ingest.job import ScraperSpec, run_job
from observe.ingest.platforms import rss

from facebook_captures import raw_items, write_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
VNE = registry.get_source(SOURCES, "rss.vnexpress.thoi-su")  # interval 20
VTV24 = registry.get_source(SOURCES, "fb.tintucvtv24")  # interval 10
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
        "TRUNCATE ingest.comment_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs, ingest.source_state, ingest.account_leases, ingest.accounts,"
        " ingest.alerts RESTART IDENTITY CASCADE"
    )


@pytest.fixture
def clock():
    return FakeClock(T0)


def fake(*args: object, needs_account: bool = False) -> ScraperSpec:
    return ScraperSpec(
        command=(sys.executable, str(FAKE_SCRAPER), *map(str, args)),
        needs_account=needs_account,
        timeout_seconds=20,
    )


def job(conn, source, clock, scraper, tmp_path, **kw):
    return run_job(conn, source, clock=clock, scraper=scraper, lock_dir=tmp_path / "locks", **kw)


def vne_items() -> list[dict]:
    return rss.split_feed(corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes())


def state(conn, source_id):
    cur = conn.execute(
        "SELECT next_due_at, cursor, consecutive_failures FROM ingest.source_state WHERE source_id = %s",
        (source_id,),
    )
    return dict(zip([c.name for c in cur.description], cur.fetchone()))


def last_run(conn):
    cur = conn.execute(
        "SELECT outcome, items_seen, items_new, items_invalid, error"
        " FROM ingest.fetch_runs ORDER BY id DESC LIMIT 1"
    )
    return dict(zip([c.name for c in cur.description], cur.fetchone()))


# --- unexpected exceptions and alerts --------------------------------------------------


def missing_scraper() -> ScraperSpec:
    # Popen raises FileNotFoundError: a failure the job has no outcome for.
    return ScraperSpec(command=("/nonexistent/observe-scraper",), timeout_seconds=20)


def test_runs_failing_with_unexpected_exceptions_still_raise_the_source_alert(
    ingest, clock, tmp_path, capfd
):
    for _ in range(3):
        with pytest.raises(FileNotFoundError):
            job(ingest, VNE, clock, missing_scraper(), tmp_path, force=True)
        clock.advance(hours=7)

    [alert] = alerts.open_alerts(ingest)
    assert (alert.kind, alert.subject) == ("source_failing", VNE.id)
    assert "3 failed runs in a row" in alert.detail
    assert alerts.log_line(alert) in capfd.readouterr().err


def test_a_failing_alert_check_does_not_hide_the_original_error(
    ingest, clock, tmp_path, monkeypatch, capfd
):
    def broken_check(conn, *, now):
        raise RuntimeError("alerts table is gone")

    monkeypatch.setattr(alerts, "check", broken_check)

    with pytest.raises(FileNotFoundError):
        job(ingest, VNE, clock, missing_scraper(), tmp_path)

    assert "alerts table is gone" in capfd.readouterr().err
    assert last_run(ingest)["outcome"] == "failed"


# --- next due time ---------------------------------------------------------------------


def test_a_tick_that_starts_earlier_in_its_minute_than_the_last_job_is_still_due(
    ingest, clock, tmp_path
):
    # Ticks are minute-aligned but jobs start a few seconds after: 03:56:46, then 04:16:03.
    out = tmp_path / "out.jsonl"
    scraper_output.write(out, vne_items()[:2])

    job(ingest, VNE, clock, fake("--replay", out), tmp_path)
    assert state(ingest, VNE.id)["next_due_at"] == datetime(2026, 11, 6, 4, 16, tzinfo=timezone.utc)

    clock.now = datetime(2026, 11, 6, 4, 16, 3, tzinfo=timezone.utc)
    second = job(ingest, VNE, clock, fake("--replay", out), tmp_path)
    assert second.outcome == "ok"
    assert state(ingest, VNE.id)["next_due_at"] == datetime(2026, 11, 6, 4, 36, tzinfo=timezone.utc)

    # The tick before it is not due.
    clock.now = datetime(2026, 11, 6, 4, 35, 58, tzinfo=timezone.utc)
    assert job(ingest, VNE, clock, fake("--replay", out), tmp_path).outcome is None


def test_backoff_is_added_to_the_floored_time_as_well(ingest, clock, tmp_path):
    job(ingest, VNE, clock, fake("--exit", 1), tmp_path)

    assert state(ingest, VNE.id)["next_due_at"] == datetime(2026, 11, 6, 4, 21, tzinfo=timezone.utc)


def test_a_skip_for_lack_of_an_account_is_floored_too(ingest, clock, tmp_path):
    result = job(ingest, VNE, clock, fake(needs_account=True), tmp_path)

    assert result.outcome == "skipped_no_account"
    assert state(ingest, VNE.id)["next_due_at"] == datetime(2026, 11, 6, 4, 16, tzinfo=timezone.utc)


# --- every item invalid ----------------------------------------------------------------


def all_invalid_output(tmp_path: Path, cursor: str) -> Path:
    """The VnExpress recording with the markup of every item broken."""
    out = tmp_path / "broken.jsonl"
    items = [{"xml": item["xml"].replace("</item>", "")} for item in vne_items()]
    scraper_output.write(out, items, cursor=cursor)
    return out


def test_a_run_where_every_item_is_invalid_fails_and_keeps_the_cursor(ingest, clock, tmp_path):
    good = tmp_path / "good.jsonl"
    scraper_output.write(good, vne_items()[:2], cursor="kept")
    job(ingest, VNE, clock, fake("--replay", good), tmp_path)
    clock.advance(minutes=20)

    result = job(ingest, VNE, clock, fake("--replay", all_invalid_output(tmp_path, "moved")), tmp_path)

    assert result.outcome == "failed"
    assert "all 60 items invalid" in result.error
    run = last_run(ingest)
    assert (run["outcome"], run["items_seen"], run["items_invalid"]) == ("failed", 60, 60)
    assert "all 60 items invalid" in run["error"]
    after = state(ingest, VNE.id)
    assert after["cursor"] == "kept"
    assert after["consecutive_failures"] == 1
    # 04:16:46 floored, plus the interval and five minutes' backoff.
    assert after["next_due_at"] == datetime(2026, 11, 6, 4, 41, tzinfo=timezone.utc)


def test_three_runs_with_every_item_invalid_raise_the_source_alert(ingest, clock, tmp_path):
    output = all_invalid_output(tmp_path, "moved")

    results = []
    for _ in range(3):
        results.append(job(ingest, VNE, clock, fake("--replay", output), tmp_path))
        clock.advance(hours=7)

    [alert] = results[2].alerts
    assert (alert.kind, alert.subject) == ("source_failing", VNE.id)
    assert "all 60 items invalid" in alert.detail


def test_some_invalid_items_are_not_a_failure(ingest, clock, tmp_path):
    items = vne_items()
    items[0] = {"xml": items[0]["xml"].replace("</item>", "")}
    out = tmp_path / "out.jsonl"
    scraper_output.write(out, items)

    assert job(ingest, VNE, clock, fake("--replay", out), tmp_path).outcome == "ok"


def test_an_empty_output_is_still_ok(ingest, clock, tmp_path):
    out = tmp_path / "empty.jsonl"
    scraper_output.write(out, [])

    assert job(ingest, VNE, clock, fake("--replay", out), tmp_path).outcome == "ok"


def test_a_read_holding_only_photo_only_posts_is_not_a_failure(ingest, clock, tmp_path):
    # A quiet page: the only posts inside the overlap have no text. Nothing is wrong with
    # the source, so this must not back off or alert.
    cookie = tmp_path / "cookies.json"
    cookie.write_text("[]")
    accounts.register(ingest, "facebook_page", "facebook-a", str(cookie), hourly_budget=40)
    items = raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path)
    output = write_output(
        tmp_path / "photos.jsonl", [{**post, "text": None} for post in items[:2]], cursor="moved"
    )

    result = job(
        ingest, VTV24, clock, fake("--replay", output, "--requests", 1, needs_account=True), tmp_path
    )

    assert result.outcome == "ok"
    after = state(ingest, VTV24.id)
    assert (after["consecutive_failures"], after["cursor"]) == (0, "moved")


# --- scraper warnings ------------------------------------------------------------------


def test_a_read_stopped_early_stays_ok_keeps_the_cursor_and_its_warning_reaches_the_job(
    ingest, clock, tmp_path
):
    out = tmp_path / "out.jsonl"
    scraper_output.write(out, vne_items()[:2])  # a stopped read has no cursor line
    warning = "observe-warning: read stopped early (post limit of 30 reached)"

    result = job(
        ingest, VNE, clock,
        fake("--replay", out, "--stderr", "another line", "--stderr", warning),
        tmp_path,
    )

    assert result.outcome == "ok"
    assert result.warnings == [warning]
    assert state(ingest, VNE.id)["cursor"] is None


def test_a_budget_spent_before_any_post_neither_fails_the_run_nor_cools_the_account(
    ingest, clock, tmp_path
):
    # What the scraper does then: exit 0, an empty output file, a warning, no cursor line.
    cookie = tmp_path / "cookies.json"
    cookie.write_text("[]")
    account_id = accounts.register(ingest, "facebook_page", "facebook-a", str(cookie), hourly_budget=40)
    warning = "observe-warning: tintucvtv24: read stopped early (request budget of 1 spent)"

    result = job(
        ingest, VTV24, clock,
        fake("--stderr", warning, "--requests", 1, needs_account=True),
        tmp_path,
    )

    assert (result.outcome, result.warnings) == ("ok", [warning])
    after = state(ingest, VTV24.id)
    assert (after["consecutive_failures"], after["cursor"]) == (0, None)
    assert ingest.execute(
        "SELECT state, consecutive_errors FROM ingest.accounts WHERE id = %s", (account_id,)
    ).fetchone() == ("active", 0)


# --- account credentials ---------------------------------------------------------------


def test_registering_an_account_with_a_relative_credential_path_is_refused(ingest):
    with pytest.raises(accounts.CredentialPathError, match="secrets/facebook-a.json.*absolute"):
        accounts.register(ingest, "facebook_page", "facebook-a", "secrets/facebook-a.json", 40)

    assert ingest.execute("SELECT count(*) FROM ingest.accounts").fetchone() == (0,)


def test_a_relative_credential_path_already_stored_fails_the_job_clearly(
    ingest, admin_conn, clock, tmp_path
):
    admin_conn.execute(
        "INSERT INTO ingest.accounts (platform, label, credential_ref, hourly_budget)"
        " VALUES ('facebook_page', 'facebook-a', 'secrets/facebook-a.json', 40)"
    )
    output = write_output(tmp_path / "out.jsonl", [])

    result = job(ingest, VTV24, clock, fake("--replay", output, needs_account=True), tmp_path)

    assert result.outcome == "failed"
    assert "secrets/facebook-a.json" in result.error and "absolute" in result.error
    run = last_run(ingest)
    assert run["outcome"] == "failed" and "absolute" in run["error"]
    assert state(ingest, VTV24.id)["consecutive_failures"] == 1
    assert ingest.execute(
        "SELECT count(*) FROM ingest.account_leases WHERE released_at IS NULL"
    ).fetchone() == (0,)
