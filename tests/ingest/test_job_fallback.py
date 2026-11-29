"""The job's fallback pool (docs/specs/facebook-anonymous.md, "Job runner", "Recording attempts",
"Status"), through the Job seam: the fake scraper program, which behaves differently on the
egress identity (a logged-out read) and on an account, and real pools in the database that are
active, cooling, dead or empty.

Never the real facebook_page scraper here: with a facebook_anon account registered it would
read Facebook logged out.
"""

from __future__ import annotations

import json
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import accounts, registry, status
from observe.ingest.job import SCRAPERS, ScraperSpec, run_job

from facebook_captures import raw_items, write_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
VTV24 = registry.get_source(SOURCES, "fb.tintucvtv24")
FAKE_SCRAPER = Path(__file__).with_name("fake_scraper.py")
T0 = datetime(2026, 11, 28, 7, 0, tzinfo=timezone.utc)
STORED_CURSOR = "2026-11-04T03:00:00Z"
NEWEST = "2026-11-04T07:00:51Z"  # the newest post in the VTV24 capture
REFUSAL = ("observe-warning: tintucvtv24: anonymous read refused (login_required):"
           " Unauthorized logged out query; 4 posts kept, cursor not moved")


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
        "TRUNCATE ingest.context_requests, ingest.raw_items, ingest.ingest_errors, ingest.alerts,"
        " ingest.fetch_runs, ingest.source_state, ingest.account_leases, ingest.accounts"
        " RESTART IDENTITY CASCADE"
    )


@pytest.fixture
def clock():
    return FakeClock(T0)


@pytest.fixture
def pools(ingest, tmp_path):
    """The egress identity in facebook_anon (budget 30) and one account in facebook_page."""
    egress = tmp_path / "egress-default.json"
    egress.write_text('{"egress": "direct"}')
    cookie = tmp_path / "facebook-a.cookies.json"
    cookie.write_text("[]")
    return {
        "anon": accounts.register(ingest, "facebook_anon", "egress-default", str(egress), hourly_budget=30),
        "page": accounts.register(ingest, "facebook_page", "facebook-a", str(cookie), hourly_budget=40),
        "egress": egress, "cookie": cookie,
    }


@pytest.fixture
def stored(ingest):
    """A source whose earlier runs stored a cursor."""
    ingest.execute("INSERT INTO ingest.source_state (source_id, cursor) VALUES (%s, %s)",
                   (VTV24.id, STORED_CURSOR))


@pytest.fixture
def vtv24(tmp_path):
    items = raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path)
    return write_output(tmp_path / "vtv24.jsonl", items, cursor=NEWEST)


def fake(*args: object) -> ScraperSpec:
    return ScraperSpec(
        command=(sys.executable, str(FAKE_SCRAPER), *map(str, args)),
        needs_account=True,
        timeout_seconds=20,
        account_pool="facebook_anon",
        fallback_pool="facebook_page",
    )


def job(ingest, clock, tmp_path, scraper):
    return run_job(ingest, VTV24, clock=clock, lock_dir=tmp_path, scraper=scraper)


def attempts(conn):
    cur = conn.execute(
        "SELECT attempt, pool, account_id, skipped_reason, exit_code, requests_used, items_seen, error"
        " FROM ingest.fetch_attempts ORDER BY run_id, attempt"
    )
    return [dict(zip([c.name for c in cur.description], r)) for r in cur.fetchall()]


def fetch_runs(conn):
    cur = conn.execute(
        "SELECT outcome, exit_code, items_seen, items_new, requests_used, error FROM ingest.fetch_runs ORDER BY id"
    )
    return [dict(zip([c.name for c in cur.description], r)) for r in cur.fetchall()]


def account(conn, account_id):
    cur = conn.execute("SELECT state, requests_this_hour FROM ingest.accounts WHERE id = %s", (account_id,))
    return cur.fetchone()


def runs_of(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def cool(conn, account_id, until):
    conn.execute("UPDATE ingest.accounts SET state = 'cooling', cooling_until = %s WHERE id = %s",
                 (until, account_id))


def test_facebook_pages_read_logged_out_first_and_fall_back_to_an_account():
    spec = SCRAPERS["facebook_page"]
    assert (spec.pool(VTV24), spec.fallback_pool) == ("facebook_anon", "facebook_page")


def test_a_refused_anonymous_read_falls_back_to_an_account_and_both_attempts_are_recorded(
    ingest, pools, stored, vtv24, clock, tmp_path
):
    runs = tmp_path / "runs.jsonl"

    result = job(ingest, clock, tmp_path, fake(
        "--replay", vtv24, "--requests", 6, "--runs", runs,
        "--egress-lines", 4, "--egress-exit", 3, "--egress-requests", 5, "--egress-stderr", REFUSAL,
    ))

    assert result.outcome == "ok"
    # Both attempts start from the stored cursor; the account one reads from the top.
    assert [(r["credentials"], r["cursor"], r["request_budget"]) for r in runs_of(runs)] == [
        (str(pools["egress"]), STORED_CURSOR, "30"), (str(pools["cookie"]), STORED_CURSOR, "40"),
    ]
    [first, second] = attempts(ingest)
    assert {k: first[k] for k in ("attempt", "pool", "account_id", "skipped_reason", "exit_code",
                                  "requests_used", "items_seen")} == {
        "attempt": 1, "pool": "facebook_anon", "account_id": pools["anon"], "skipped_reason": None,
        "exit_code": 3, "requests_used": 5, "items_seen": 4,
    }
    assert "anonymous read refused (login_required)" in first["error"]
    assert second == {
        "attempt": 2, "pool": "facebook_page", "account_id": pools["page"], "skipped_reason": None,
        "exit_code": 0, "requests_used": 6, "items_seen": 15, "error": None,
    }
    # One run: the last attempt's outcome, items summed, requests the total.
    assert fetch_runs(ingest) == [{
        "outcome": "ok", "exit_code": 0, "items_seen": 19, "items_new": 15, "requests_used": 11, "error": None,
    }]
    # Each attempt reported its own lease: the egress cools, the account spent its requests.
    assert account(ingest, pools["anon"]) == ("cooling", 5)
    assert account(ingest, pools["page"]) == ("active", 6)
    assert ingest.execute("SELECT cursor FROM ingest.source_state WHERE source_id = %s",
                          (VTV24.id,)).fetchone() == (NEWEST,)
    assert result.warnings == [REFUSAL]


def test_a_cooling_egress_sends_the_run_straight_to_an_account(ingest, pools, vtv24, clock, tmp_path):
    cool(ingest, pools["anon"], T0 + timedelta(minutes=40))
    runs = tmp_path / "runs.jsonl"

    result = job(ingest, clock, tmp_path, fake("--replay", vtv24, "--requests", 6, "--runs", runs))

    assert result.outcome == "ok"
    assert [r["credentials"] for r in runs_of(runs)] == [str(pools["cookie"])]
    [first, second] = attempts(ingest)
    assert (first["attempt"], first["pool"], first["account_id"], first["exit_code"]) == (1, "facebook_anon", None, None)
    assert "cooling" in first["skipped_reason"]
    assert (second["pool"], second["account_id"], second["exit_code"]) == ("facebook_page", pools["page"], 0)


def test_with_no_egress_registered_the_run_goes_to_an_account(ingest, tmp_path, vtv24, clock):
    cookie = tmp_path / "c.json"
    cookie.write_text("[]")
    accounts.register(ingest, "facebook_page", "facebook-a", str(cookie), hourly_budget=40)

    result = job(ingest, clock, tmp_path, fake("--replay", vtv24, "--requests", 6))

    assert result.outcome == "ok"
    assert [(a["pool"], a["skipped_reason"]) for a in attempts(ingest)] == [
        ("facebook_anon", "no account registered"), ("facebook_page", None),
    ]


@pytest.mark.parametrize("code, outcome", [(0, "ok"), (1, "partial"), (2, "partial"), (4, "partial")])
def test_exits_other_than_3_never_fall_back(ingest, pools, stored, vtv24, clock, tmp_path, code, outcome):
    runs = tmp_path / "runs.jsonl"

    result = job(ingest, clock, tmp_path, fake(
        "--replay", vtv24, "--requests", 6, "--runs", runs,
        "--egress-lines", 4, "--egress-exit", code, "--egress-requests", 5,
    ))

    assert result.outcome == outcome
    assert len(runs_of(runs)) == 1
    assert [(a["attempt"], a["pool"], a["exit_code"]) for a in attempts(ingest)] == [(1, "facebook_anon", code)]
    assert account(ingest, pools["page"]) == ("active", 0)


def test_a_timed_out_anonymous_read_does_not_fall_back(ingest, pools, clock, tmp_path):
    spec = fake("--sleep", 5)
    spec = ScraperSpec(spec.command, True, 0.5, "facebook_anon", "facebook_page")

    result = job(ingest, clock, tmp_path, spec)

    assert result.outcome == "failed"
    assert [a["pool"] for a in attempts(ingest)] == ["facebook_anon"]


def test_a_refusal_with_no_account_to_fall_back_on_ends_with_the_first_attempt(
    ingest, pools, stored, vtv24, clock, tmp_path
):
    cool(ingest, pools["page"], T0 + timedelta(minutes=40))

    result = job(ingest, clock, tmp_path, fake(
        "--replay", vtv24, "--egress-lines", 4, "--egress-exit", 3, "--egress-requests", 5,
    ))

    assert result.outcome == "partial"  # attempt 1 wrote items
    [run] = fetch_runs(ingest)
    assert (run["exit_code"], run["items_seen"], run["requests_used"]) == (3, 4, 5)
    # The error names both: the refusal and the missing fallback.
    assert "rate limited or blocked (exit 3)" in run["error"]
    assert "no facebook_page account available" in run["error"]
    second = attempts(ingest)[1]
    assert (second["attempt"], second["pool"], second["account_id"]) == (2, "facebook_page", None)
    assert "cooling" in second["skipped_reason"]
    assert ingest.execute("SELECT cursor FROM ingest.source_state WHERE source_id = %s",
                          (VTV24.id,)).fetchone() == (STORED_CURSOR,)


def test_a_refusal_before_any_post_with_no_fallback_is_a_failed_run(ingest, pools, clock, tmp_path):
    cool(ingest, pools["page"], T0 + timedelta(minutes=40))

    result = job(ingest, clock, tmp_path, fake("--egress-exit", 3, "--egress-requests", 1))

    assert result.outcome == "failed"


def test_neither_pool_available_skips_the_run_and_alerts(ingest, pools, clock, tmp_path):
    cool(ingest, pools["anon"], T0 + timedelta(minutes=40))
    # An account the pool already marked dead (its alert not yet raised).
    ingest.execute("UPDATE ingest.accounts SET state = 'dead', last_error = 'session expired' WHERE id = %s",
                   (pools["page"],))
    runs = tmp_path / "runs.jsonl"

    result = job(ingest, clock, tmp_path, fake("--runs", runs))

    assert result.outcome == "skipped_no_account"
    assert runs_of(runs) == []
    assert "facebook_anon" in result.error and "facebook_page" in result.error
    assert [(a["attempt"], a["pool"], a["account_id"]) for a in attempts(ingest)] == [
        (1, "facebook_anon", None), (2, "facebook_page", None),
    ]
    assert [(a.kind, a.subject) for a in result.alerts] == [("account_dead", "facebook_page/facebook-a")]
    # Not a source failure: due again after the normal interval.
    assert ingest.execute("SELECT consecutive_failures FROM ingest.source_state WHERE source_id = %s",
                          (VTV24.id,)).fetchone() == (0,)


def test_a_job_without_a_fallback_pool_records_its_one_attempt(ingest, clock, tmp_path, vtv24):
    spec = ScraperSpec(command=(sys.executable, str(FAKE_SCRAPER), "--replay", str(vtv24)))

    run_job(ingest, VTV24, clock=clock, lock_dir=tmp_path, scraper=spec)

    assert attempts(ingest) == [{
        "attempt": 1, "pool": None, "account_id": None, "skipped_reason": None, "exit_code": 0,
        "requests_used": None, "items_seen": 15, "error": None,
    }]


# --- status ------------------------------------------------------------------------------


def test_status_splits_requests_by_pool_and_shows_the_anonymous_success_rate(
    ingest, pools, stored, vtv24, clock, tmp_path
):
    # 1: logged out, ok. 2: refused, fallback. 3: egress cooling (after 2), straight to an
    # account. 4: refused again once it is back, fallback.
    job(ingest, clock, tmp_path, fake("--replay", vtv24, "--requests", 2))
    clock.advance(minutes=10)
    job(ingest, clock, tmp_path, fake("--replay", vtv24, "--requests", 6, "--egress-exit", 3,
                                      "--egress-requests", 1, "--egress-stderr", REFUSAL))
    clock.advance(minutes=10)
    job(ingest, clock, tmp_path, fake("--replay", vtv24, "--requests", 6))
    clock.advance(hours=1)
    job(ingest, clock, tmp_path, fake(
        "--replay", vtv24, "--requests", 6, "--egress-exit", 3, "--egress-requests", 1,
        "--egress-stderr", "observe-warning: tintucvtv24: anonymous read refused (rate_limit):"
                           " Rate limit exceeded (code 1675004); 0 posts kept, cursor not moved",
    ))

    report = status.collect(ingest, SOURCES, now=clock())

    [source] = [s for s in report.sources if s.source_id == VTV24.id]
    assert source.requests_24h == 2 + 1 + 6 + 6 + 1 + 6
    assert source.requests_by_pool_24h == {"facebook_anon": 4, "facebook_page": 18}
    [line] = [f for f in report.fallback_pools if f.platform == "facebook_page"]
    assert (line.platform, line.pool, line.fallback_pool) == ("facebook_page", "facebook_anon", "facebook_page")
    assert (line.ran, line.succeeded, line.fell_back, line.straight_to_fallback) == (3, 1, 2, 1)
    assert line.refused == {"login_required": 1, "rate_limit": 1}
    text = status.render(report)
    assert "requests_24h=22 (facebook_anon=4 facebook_page=18)" in text
    assert ("facebook_page logged out (facebook_anon) 24h: success 1/3 (33%), refused by kind:"
            " login_required=1 rate_limit=1, fell back to facebook_page: 2, straight to facebook_page: 1") in text


def test_status_counts_only_fallbacks_that_had_an_account(ingest, pools, stored, vtv24, clock, tmp_path):
    cool(ingest, pools["page"], T0 + timedelta(hours=2))
    job(ingest, clock, tmp_path, fake("--egress-exit", 3, "--egress-requests", 1, "--egress-stderr", REFUSAL))

    [line] = [f for f in status.collect(ingest, SOURCES, now=clock()).fallback_pools if f.platform == "facebook_page"]

    assert (line.refused, line.fell_back) == ({"login_required": 1}, 0)


def test_status_shows_a_resolver_s_fallback_line_only_while_it_is_enabled(ingest):
    def lines():
        return [f.platform for f in status.collect(ingest, SOURCES, now=T0).fallback_pools]

    ingest.execute("DELETE FROM ingest.context_resolvers WHERE id = 'facebook'")
    ingest.execute("INSERT INTO ingest.context_resolvers (id, accepts, produces, account_platform, enabled,"
                   " updated_at) VALUES ('facebook', '[]', '{comments}', 'facebook_anon', false, %s)", (T0,))
    try:
        assert "context.facebook" not in lines()
        ingest.execute("UPDATE ingest.context_resolvers SET enabled = true WHERE id = 'facebook'")
        assert "context.facebook" in lines()
    finally:
        ingest.execute("DELETE FROM ingest.context_resolvers WHERE id = 'facebook'")


# --- what the egress identity hears (docs/specs/facebook-anonymous.md, decided 2026-11-28) ---


@pytest.mark.parametrize("kind", ["timeline_ended", "empty", "budget_spent"])
def test_a_page_specific_refusal_falls_back_without_cooling_the_egress(
    ingest, pools, stored, vtv24, clock, tmp_path, kind
):
    runs = tmp_path / "runs.jsonl"
    line = (f"observe-warning: tintucvtv24: anonymous read refused ({kind}): what happened;"
            " 0 posts kept, cursor not moved")

    result = job(ingest, clock, tmp_path, fake(
        "--replay", vtv24, "--requests", 6, "--runs", runs,
        "--egress-lines", 0, "--egress-exit", 3, "--egress-requests", 1, "--egress-stderr", line,
    ))

    assert result.outcome == "ok"
    assert len(runs_of(runs)) == 2  # it fell back
    assert account(ingest, pools["anon"]) == ("active", 1)


@pytest.mark.parametrize("stderr", [
    "observe-warning: tintucvtv24: anonymous read refused (http_429): HTTP 429; 0 posts kept, cursor not moved",
    "facebook_page scraper: tintucvtv24: rate limited or blocked: no warning line",
], ids=["address-level kind", "no refusal warning"])
def test_an_address_level_refusal_cools_the_egress(ingest, pools, stored, vtv24, clock, tmp_path, stderr):
    job(ingest, clock, tmp_path, fake("--replay", vtv24, "--egress-lines", 0, "--egress-exit", 3,
                                      "--egress-requests", 1, "--egress-stderr", stderr))

    assert account(ingest, pools["anon"])[0] == "cooling"
