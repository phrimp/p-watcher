"""The context job on a pair of pools (docs/specs/facebook-anonymous.md, "`facebook` resolver"):
the resolver reads logged out on the egress identity first and falls back to an account when
Facebook refuses, through the Job seam with the fake resolver (which behaves differently on the
egress) and real pools that are active, cooling or empty."""

from __future__ import annotations

import json
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import accounts, registry, scraper_output
from observe.ingest.context_job import run_context_job
from observe.ingest.platforms import rss
from observe.ingest.resolvers import RESOLVERS, Resolver
from observe.ingest.runner import ingest_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
VNE = registry.get_source(SOURCES, "rss.vnexpress.thoi-su")
FAKE = Path(__file__).with_name("fake_resolver.py")
T0 = datetime(2026, 11, 28, 3, 0, tzinfo=timezone.utc)
JOB = registry.ContextJob("facebook", True, 15, 5, 20)
REFUSAL = ("observe-warning: facebook resolver: anonymous read refused (login_required):"
           " Unauthorized logged out query; the remaining requests wait for an account")


class Clock:
    def __init__(self) -> None:
        self.now = T0

    def __call__(self) -> datetime:
        return self.now


@pytest.fixture
def ingest(admin_conn, role_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute(
        "TRUNCATE ingest.context_requests, ingest.raw_items, ingest.ingest_errors, ingest.fetch_runs,"
        " ingest.source_state, ingest.account_leases, ingest.accounts, ingest.alerts RESTART IDENTITY CASCADE"
    )


@pytest.fixture
def pools(ingest, tmp_path):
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
def three(ingest, role_conn, tmp_path):
    """Three inbox items with an open facebook request each: (request id, item external id)."""
    body = corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes()
    out = tmp_path / "feed.jsonl"
    scraper_output.write(out, rss.split_feed(body))
    ingest_output(ingest, VNE, out, fetched_at=T0)
    rows = ingest.execute(
        "SELECT id, external_id, context_offers->0 FROM ingest.raw_items ORDER BY id LIMIT 3"
    ).fetchall()
    pipeline = role_conn("pipeline_writer")
    return [
        (pipeline.execute(
            "INSERT INTO ingest.context_requests (raw_item_id, round, resolver, targets, requested_at)"
            " VALUES (%s, 0, 'facebook', %s, %s) RETURNING id",
            (item_id, json.dumps([offer]), T0 - timedelta(minutes=5)),
        ).fetchone()[0], external_id)
        for item_id, external_id, offer in rows
    ]


COMMENT = {"kind": "comment", "id": "c1", "text": "kẹt cứng ở cầu Sài Gòn",
           "published_at": "2026-11-28T02:00:00Z", "reactions": 3}
FOUND = {"items": [COMMENT], "targets": [{"result": "found", "reason": ""}]}


def resolver(tmp_path, *args: object) -> Resolver:
    return Resolver("facebook", ({"url": {"hosts": ["*"], "except": []}},), ("comments", "post"),
                    "facebook_anon", (sys.executable, str(FAKE), *map(str, args)), fallback_platform="facebook_page")


def script(tmp_path, name: str, plan: dict) -> Path:
    path = tmp_path / name
    path.write_text(json.dumps(plan, ensure_ascii=False))
    return path


def attempts(conn):
    return conn.execute(
        "SELECT attempt, pool, account_id, skipped_reason IS NOT NULL, exit_code, requests_used, items_seen"
        " FROM ingest.fetch_attempts ORDER BY run_id, attempt"
    ).fetchall()


def states(conn):
    return [(r[0], r[1]) for r in conn.execute(
        "SELECT state, attempts FROM ingest.context_requests ORDER BY id").fetchall()]


def runs_of(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def test_the_facebook_resolver_reads_logged_out_first_and_falls_back_to_an_account():
    facebook = RESOLVERS["facebook"]
    assert (facebook.account_platform, facebook.fallback_platform) == ("facebook_anon", "facebook_page")


def test_a_refusal_falls_back_to_an_account_for_the_requests_left(ingest, pools, three, tmp_path):
    (ra, a), (rb, b), (rc, c) = three
    runs = tmp_path / "runs.jsonl"
    fake = resolver(
        tmp_path, "--runs", runs, "--requests", 8,
        "--script", script(tmp_path, "account.json", {b: FOUND, c: FOUND}),
        # Logged out: a's comments, then Facebook refuses; b and c wait.
        "--egress-script", script(tmp_path, "anon.json", {a: FOUND}), "--egress-exit", 3,
        "--egress-requests", 3, "--egress-defer-rest", "--egress-stderr", REFUSAL,
    )

    result = run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)

    assert result.outcome == "ok"
    assert [(r["credentials"], r["requests"]) for r in runs_of(runs)] == [
        (str(pools["egress"]), [ra, rb, rc]), (str(pools["cookie"]), [rb, rc]),
    ]
    assert states(ingest) == [("answered", 0)] * 3
    assert attempts(ingest) == [
        (1, "facebook_anon", pools["anon"], False, 3, 3, 1),
        (2, "facebook_page", pools["page"], False, 0, 8, 2),
    ]
    run = ingest.execute("SELECT outcome, exit_code, items_seen, requests_used FROM ingest.fetch_runs").fetchone()
    assert run == ("ok", 0, 3, 11)
    assert ingest.execute("SELECT state FROM ingest.accounts WHERE id = %s", (pools["anon"],)).fetchone() == ("cooling",)


def test_reconstructed_anonymous_comments_answer_their_requests_without_an_account(ingest, pools, three, tmp_path):
    # Logged out, Facebook reportedly gives about 20 comments a post (reconstructed, not recorded:
    # the live sample is pending): a short list is an answer, not a refusal.
    (ra, a), (rb, b), (rc, c) = three
    comments = [{**COMMENT, "id": f"c{i}"} for i in range(20)]
    plan = {x: {"items": comments, "targets": [{"result": "found", "reason": ""}]} for x in (a, b, c)}
    runs = tmp_path / "runs.jsonl"
    fake = resolver(tmp_path, "--runs", runs, "--egress-script", script(tmp_path, "anon.json", plan),
                    "--egress-requests", 6)

    result = run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)

    assert result.outcome == "ok"
    assert len(runs_of(runs)) == 1
    assert states(ingest) == [("answered", 0)] * 3
    assert attempts(ingest) == [(1, "facebook_anon", pools["anon"], False, 0, 6, 60)]
    assert ingest.execute("SELECT requests_this_hour FROM ingest.accounts WHERE id = %s",
                          (pools["page"],)).fetchone() == (0,)


def test_a_cooling_egress_sends_the_requests_straight_to_an_account(ingest, pools, three, tmp_path):
    ingest.execute("UPDATE ingest.accounts SET state = 'cooling', cooling_until = %s WHERE id = %s",
                   (T0 + timedelta(minutes=30), pools["anon"]))
    (_, a), (_, b), (_, c) = three
    runs = tmp_path / "runs.jsonl"
    fake = resolver(tmp_path, "--runs", runs, "--script", script(tmp_path, "s.json", {a: FOUND, b: FOUND, c: FOUND}))

    result = run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)

    assert result.outcome == "ok"
    assert [r["credentials"] for r in runs_of(runs)] == [str(pools["cookie"])]
    assert [row[:4] for row in attempts(ingest)] == [
        (1, "facebook_anon", None, True), (2, "facebook_page", pools["page"], False),
    ]


def test_neither_pool_available_lets_the_claims_go(ingest, pools, three, tmp_path):
    for account_id in (pools["anon"], pools["page"]):
        ingest.execute("UPDATE ingest.accounts SET state = 'cooling', cooling_until = %s WHERE id = %s",
                       (T0 + timedelta(minutes=30), account_id))

    result = run_context_job(ingest, JOB, resolver(tmp_path), clock=Clock(), lock_dir=tmp_path)

    assert result.outcome == "skipped_no_account"
    assert "facebook_anon" in result.error and "facebook_page" in result.error
    assert states(ingest) == [("open", 0)] * 3
    assert [row[:4] for row in attempts(ingest)] == [(1, "facebook_anon", None, True), (2, "facebook_page", None, True)]


def test_a_refusal_with_no_account_to_fall_back_on_lets_the_rest_wait(ingest, pools, three, tmp_path):
    ingest.execute("UPDATE ingest.accounts SET state = 'dead' WHERE id = %s", (pools["page"],))
    (_, a), _, _ = three
    fake = resolver(tmp_path, "--egress-script", script(tmp_path, "anon.json", {a: FOUND}), "--egress-exit", 3,
                    "--egress-defer-rest", "--egress-stderr", REFUSAL)

    result = run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)

    assert result.outcome == "partial"
    assert "rate limited or blocked (exit 3)" in result.error and "no facebook_page account" in result.error
    # b and c were never tried: open again, no attempt counted.
    assert states(ingest) == [("answered", 0), ("open", 0), ("open", 0)]
    assert [row[:4] for row in attempts(ingest)] == [
        (1, "facebook_anon", pools["anon"], False), (2, "facebook_page", None, True),
    ]


def test_a_resolver_without_an_account_records_one_attempt(ingest, three, tmp_path):
    (_, a), (_, b), (_, c) = three
    fake = Resolver("facebook", (), ("comments",), None,
                    (sys.executable, str(FAKE), "--script", str(script(tmp_path, "s.json", {a: FOUND}))))

    run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)

    assert attempts(ingest) == [(1, None, None, False, 0, None, 1)]


def test_a_refusal_on_the_fallback_pool_does_not_blame_the_skipped_first_pool(ingest, pools, three, tmp_path):
    ingest.execute("UPDATE ingest.accounts SET state = 'cooling', cooling_until = %s WHERE id = %s",
                   (T0 + timedelta(minutes=30), pools["anon"]))

    result = run_context_job(ingest, JOB, resolver(tmp_path, "--exit", 3, "--defer-rest"), clock=Clock(),
                             lock_dir=tmp_path)

    assert result.outcome == "failed"
    assert "rate limited or blocked (exit 3)" in result.error and "fallback:" not in result.error


def test_a_post_needing_a_login_falls_back_without_cooling_the_egress(ingest, pools, three, tmp_path):
    (_, a), (_, b), (_, c) = three
    line = ("observe-warning: facebook resolver: anonymous read refused (post_login_required): library: Login"
            " required; the remaining requests wait for an account")
    runs = tmp_path / "runs.jsonl"
    # Logged out, the first post needs a login: nothing answered, every request deferred.
    fake = resolver(tmp_path, "--runs", runs,
                    "--script", script(tmp_path, "account.json", {a: FOUND, b: FOUND, c: FOUND}),
                    "--egress-script", script(tmp_path, "anon.json", {}),
                    "--egress-exit", 3, "--egress-requests", 1, "--egress-defer-rest", "--egress-stderr", line)

    result = run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)

    assert result.outcome == "ok"
    assert [r["credentials"] for r in runs_of(runs)] == [str(pools["egress"]), str(pools["cookie"])]
    assert states(ingest) == [("answered", 0)] * 3
    assert ingest.execute("SELECT state FROM ingest.accounts WHERE id = %s", (pools["anon"],)).fetchone() == ("active",)


def test_each_retried_request_keeps_the_reason_of_the_attempt_that_left_it(ingest, pools, three, tmp_path):
    (ra, a), (rb, b), (rc, c) = three
    # Logged out: a gets no answer line and the run ends ok-looking but short; b and c are
    # deferred by a refusal. The account then answers b and leaves c without an answer.
    fake = resolver(
        tmp_path, "--script", script(tmp_path, "account.json", {b: FOUND, c: {"items": [], "no_answer": True}}),
        "--egress-script", script(tmp_path, "anon.json", {a: {"items": [], "no_answer": True}}),
        "--egress-exit", 3, "--egress-defer-rest", "--egress-stderr", REFUSAL,
    )

    run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)

    errors = dict(ingest.execute("SELECT id, last_error FROM ingest.context_requests").fetchall())
    assert "rate limited or blocked (exit 3)" in errors[ra]
    assert "no answer for 1 of 2 requests" in errors[rc] and "exit 3" not in errors[rc]
