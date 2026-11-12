"""Seam 2 (docs/specs/context-requests.md, Testing Decisions): the job runner's context
jobs, with a fake resolver (tests/ingest/fake_resolver.py) answering real inbox items'
requests from a script, against a migrated database and a fake clock."""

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
from observe.ingest.resolvers import Resolver
from observe.ingest.runner import ingest_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
VNE = registry.get_source(SOURCES, "rss.vnexpress.thoi-su")
FAKE = Path(__file__).with_name("fake_resolver.py")
T0 = datetime(2026, 11, 6, 3, 56, 46, tzinfo=timezone.utc)
JOB = registry.ContextJob("article", True, 5, 10, 20)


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


def vnexpress_items(conn, tmp_path, n: int) -> list[tuple[int, str, dict]]:
    """The recorded VnExpress feed in the inbox; the first n items' (id, external id, offer)."""
    body = corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes()
    out = tmp_path / "feed.jsonl"
    scraper_output.write(out, rss.split_feed(body))
    ingest_output(conn, VNE, out, fetched_at=T0)
    return conn.execute(
        "SELECT id, external_id, context_offers->0 FROM ingest.raw_items ORDER BY id LIMIT %s", (n,)
    ).fetchall()


@pytest.fixture
def pipeline(role_conn):
    """The pipeline's role: it writes the requests (ingestion may not)."""
    return role_conn("pipeline_writer")


def request(conn, raw_item_id: int, offer: dict, resolver: str = "article") -> int:
    """A request as the pipeline writes it (``conn`` acts as pipeline_writer)."""
    return conn.execute(
        "INSERT INTO ingest.context_requests (raw_item_id, round, resolver, targets, requested_at)"
        " VALUES (%s, 0, %s, %s, %s) RETURNING id",
        (raw_item_id, resolver, json.dumps([offer]), T0 - timedelta(minutes=5)),
    ).fetchone()[0]


def resolver(tmp_path, script: dict, *args: object, account: str | None = None) -> Resolver:
    path = tmp_path / "script.json"
    path.write_text(json.dumps(script, ensure_ascii=False))
    return Resolver("article", ({"url": {"hosts": ["*"], "except": []}},), ("article",), account,
                    (sys.executable, str(FAKE), "--script", str(path), *map(str, args)))


def requests(conn):
    return conn.execute(
        "SELECT id, state, attempts, answer, last_error FROM ingest.context_requests ORDER BY id"
    ).fetchall()


ARTICLE = {"kind": "article", "id": "https://vnexpress.net/x.html", "url": "https://vnexpress.net/x.html",
           "title": "Bài đầy đủ", "text": "Vụ việc xảy ra tại nút giao An Phú, TP Thủ Đức.",
           "published_at": "2026-11-06T02:00:00Z"}


def test_a_run_answers_found_contexts_and_nothing_and_retries_the_rest(ingest, pipeline, tmp_path):
    (a, a_ext, a_offer), (b, b_ext, b_offer), (c, c_ext, c_offer) = vnexpress_items(ingest, tmp_path, 3)
    ra, rb, rc = request(pipeline, a, a_offer), request(pipeline, b, b_offer), request(pipeline, c, c_offer)
    script = {
        a_ext: {"items": [ARTICLE], "targets": [{"result": "found", "reason": ""}]},
        b_ext: {"targets": [{"result": "gone", "reason": "HTTP 404"}]},
        # c: no line at all (the resolver ran out of time on it)
    }
    record = tmp_path / "record.json"

    result = run_context_job(ingest, JOB, resolver(tmp_path, script, "--record", record),
                             clock=Clock(), lock_dir=tmp_path)

    # c had no answer line: the run is partial.
    assert result.outcome == "partial" and "no answer for 1 of 3 requests" in result.error
    got = {r[0]: r for r in requests(ingest)}
    # a: resolved, its article stored under it in the inbox.
    assert got[ra][1] == "answered" and got[ra][3]["outcome"] == "resolved"
    [context] = got[ra][3]["contexts"]
    row = ingest.execute(
        "SELECT source_id, item_kind, parent_external_id, text, author_label FROM ingest.raw_items WHERE id = %s",
        (context["raw_item_id"],),
    ).fetchone()
    assert row == (VNE.id, "article", a_ext, ARTICLE["text"], None)
    assert context["kind"] == "article"
    # Its id lives in the parent's space: never the RSS item itself (whose id is a URL too).
    assert ingest.execute("SELECT external_id FROM ingest.raw_items WHERE id = %s",
                          (context["raw_item_id"],)).fetchone() == (f"context:{a_ext}:{ARTICLE['id']}",)
    # b: nothing there; answered unresolvable with the target's reason.
    assert got[rb][1:3] == ("answered", 0)
    assert got[rb][3] == {"outcome": "unresolvable",
                          "targets": [{"target": b_offer["target"], "result": "gone", "reason": "HTTP 404"}]}
    # c: no answer: open again, one attempt counted.
    assert got[rc][1:3] == ("open", 1)
    # The resolver saw the requests with their item, and no database.
    seen = json.loads(record.read_text())
    assert [(r["request"], r["external_id"], r["targets"]) for r in seen["requests"]] == [
        (ra, a_ext, [a_offer]), (rb, b_ext, [b_offer]), (rc, c_ext, [c_offer]),
    ]
    assert seen["database_env"] == [] and seen["credentials"] is None
    run = ingest.execute("SELECT source_id, outcome, items_seen, items_new FROM ingest.fetch_runs").fetchall()
    assert run == [("context.article", "partial", 1, 1)]


def test_a_request_with_no_answer_three_times_is_answered_failed(ingest, pipeline, tmp_path):
    [(a, _, offer)] = vnexpress_items(ingest, tmp_path, 1)
    request(pipeline, a, offer)
    clock = Clock()
    fake = resolver(tmp_path, {}, "--exit", 1)
    for _ in range(3):
        run_context_job(ingest, JOB, fake, clock=clock, lock_dir=tmp_path)
        clock.now += timedelta(minutes=5)
    [(_, state, attempts, answer, error)] = requests(ingest)
    assert (state, attempts) == ("answered", 3)
    assert answer["outcome"] == "unresolvable"
    assert answer["targets"][0]["result"] == "failed"
    assert "exit 1" in error
    # Three failed runs in a row: the resolver is alerted on like a source.
    alerts = ingest.execute("SELECT kind, subject FROM ingest.alerts WHERE cleared_at IS NULL").fetchall()
    assert alerts == [("source_failing", "context.article")]


def test_no_open_request_means_no_run_and_a_resolver_needing_an_account_waits_for_one(ingest, pipeline, tmp_path):
    assert run_context_job(ingest, JOB, resolver(tmp_path, {}), clock=Clock(), lock_dir=tmp_path).outcome is None
    assert ingest.execute("SELECT count(*) FROM ingest.fetch_runs").fetchone() == (0,)

    [(a, _, offer)] = vnexpress_items(ingest, tmp_path, 1)
    request(pipeline, a, offer)
    needs = resolver(tmp_path, {}, account="facebook_page")
    result = run_context_job(ingest, JOB, needs, clock=Clock(), lock_dir=tmp_path)
    assert result.outcome == "skipped_no_account"
    # The claim was let go without counting an attempt.
    assert [(r[1], r[2]) for r in requests(ingest)] == [("open", 0)]

    cookie = tmp_path / "cookies.json"
    cookie.write_text("{}")
    accounts.register(ingest, "facebook_page", "account-a", str(cookie), hourly_budget=10)
    record = tmp_path / "record.json"
    needs = resolver(tmp_path, {}, "--record", record, "--requests", 3, account="facebook_page")
    run_context_job(ingest, JOB, needs, clock=Clock(), lock_dir=tmp_path)
    assert json.loads(record.read_text())["credentials"] == str(cookie)
    assert ingest.execute("SELECT requests_used FROM ingest.fetch_runs ORDER BY id DESC LIMIT 1").fetchone() == (3,)


def test_a_claim_left_by_a_run_that_died_is_claimed_again_after_its_time(ingest, pipeline, tmp_path):
    [(a, a_ext, offer)] = vnexpress_items(ingest, tmp_path, 1)
    rid = request(pipeline, a, offer)
    # A run claimed it and died: its claim lasts the job's time limit plus a margin.
    ingest.execute("UPDATE ingest.context_requests SET state = 'claimed', claimed_until = %s WHERE id = %s",
                   (T0 + timedelta(minutes=1), rid))
    fake = resolver(tmp_path, {a_ext: {"targets": [{"result": "none", "reason": "no text"}]}})
    clock = Clock()
    assert run_context_job(ingest, JOB, fake, clock=clock, lock_dir=tmp_path).outcome is None
    clock.now = T0 + timedelta(minutes=2)
    assert run_context_job(ingest, JOB, fake, clock=clock, lock_dir=tmp_path).outcome == "ok"
    assert [(r[1], r[3]["outcome"]) for r in requests(ingest)] == [("answered", "unresolvable")]


def test_the_facebook_resolvers_recorded_answer_is_stored_under_its_post(ingest, pipeline, tmp_path, admin_conn):
    local = corpus.require_local()  # the recorded comments are private: skipped without them
    recording = local.fixture("context-facebook-vtv24-1482540164081850-20261112").path
    # A VTV24 post in the inbox (the recorded timeline), with a comments request for it.
    vtv24 = registry.get_source(SOURCES, "fb.tintucvtv24")
    from facebook_captures import raw_items, write_output
    posts = raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path)[:1]
    ingest_output(ingest, vtv24, write_output(tmp_path / "timeline.jsonl", posts), fetched_at=T0)
    item_id, external_id = ingest.execute("SELECT id, external_id FROM ingest.raw_items").fetchone()
    offer = {"target": {"post": {"platform": "facebook_page", "external_id": external_id,
                                 "url": f"https://www.facebook.com/{external_id}"}},
             "produces": "comments", "hint": {"comments": 29}}
    request(pipeline, item_id, offer, resolver="facebook")
    cookie = tmp_path / "cookies.json"
    cookie.write_text("{}")
    accounts.register(ingest, "facebook_page", "account-a", str(cookie), hourly_budget=30)
    fake = Resolver("facebook", ({"post": ["facebook_page"]},), ("comments", "post"), "facebook_page",
                    (sys.executable, str(FAKE), "--replay", str(recording), "--requests", "8"))

    result = run_context_job(ingest, registry.ContextJob("facebook", True, 15, 5, 300), fake,
                             clock=Clock(), lock_dir=tmp_path)

    assert result.outcome == "ok"
    rows = ingest.execute(
        "SELECT item_kind, parent_external_id, author_label, source_id FROM ingest.raw_items"
        " WHERE parent_external_id IS NOT NULL"
    ).fetchall()
    assert len(rows) == 26  # 25 comments and the post read by its link
    assert {r[0] for r in rows} == {"comment", "post"}
    assert all(r[1] == external_id and r[2] is None and r[3] == vtv24.id for r in rows)
    [(state, answer)] = ingest.execute("SELECT state, answer FROM ingest.context_requests").fetchall()
    assert state == "answered" and answer["outcome"] == "resolved" and len(answer["contexts"]) == 26
    assert ingest.execute("SELECT requests_used FROM ingest.fetch_runs").fetchone() == (8,)


def test_a_request_the_resolver_deferred_waits_without_an_attempt(ingest, pipeline, tmp_path):
    [(a, a_ext, offer)] = vnexpress_items(ingest, tmp_path, 1)
    request(pipeline, a, offer)
    out = tmp_path / "deferred.jsonl"
    out.write_text(json.dumps({"defer": 0, "reason": "request budget spent"}) + "\n")
    fake = resolver(tmp_path, {}, "--replay", out)
    result = run_context_job(ingest, JOB, fake, clock=Clock(), lock_dir=tmp_path)
    assert result.outcome == "ok"
    assert [(r[1], r[2]) for r in requests(ingest)] == [("open", 0)]
