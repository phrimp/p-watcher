"""Replay (ingestion spec, "Replay"; user story 39): stored payloads for a source and
time range → parse + adapt again → ingest. Only changed content makes new versions.

The inbox is filled from the committed Thanh Niên recording (corpus/rss, manifest:
titles are double-escaped HTML). To stand for rows written by an older parser that
missed the second unescape, one row is set back to the title that parser produced
(the XML-decoded title, copied by hand from the recording); replay with today's
parser must turn it into a new version and leave the other 49 items alone.
"""

from __future__ import annotations

import sys
import threading
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import envelope, registry, scraper_output
from observe.ingest.job import ScraperSpec, run_job
from observe.ingest.locks import source_lock
from observe.ingest.platforms import rss
from observe.ingest.replay import ReplayLocked, replay
from observe.ingest.replay import main as replay_main
from observe.ingest.runner import ingest_output

from facebook_captures import raw_items, write_output

REPO_ROOT = Path(__file__).resolve().parents[2]
FAKE_SCRAPER = Path(__file__).with_name("fake_scraper.py")
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
THANHNIEN = registry.get_source(SOURCES, "rss.thanhnien.thoi-su")
VTV24 = registry.get_source(SOURCES, "fb.tintucvtv24")
FETCHED_AT = datetime(2026, 11, 6, 3, 56, 46, tzinfo=timezone.utc)
HOAN_ID = (
    "https://thanhnien.vn/cuu-thu-truong-nguyen-ba-hoan-hau-toa-phuc-tham-vu-nhan-hoi-lo-"
    "hon-16-ti-18526110610381486.htm"
)
# <title><![CDATA[...]]></title> in the recording, i.e. what a single-unescape parser kept.
OLD_PARSER_TITLE = (
    "Cựu Thứ trưởng Nguyễn B&aacute; Hoan hầu t&ograve;a ph&uacute;c thẩm vụ nhận hối lộ hơn 16 tỉ"
)
FIXED_TITLE = "Cựu Thứ trưởng Nguyễn Bá Hoan hầu tòa phúc thẩm vụ nhận hối lộ hơn 16 tỉ"
LONG_AGO = datetime(2026, 1, 1, tzinfo=timezone.utc)


@pytest.fixture
def ingest(admin_conn, role_conn, tmp_path):
    conn = role_conn("ingest_writer")
    body = corpus.committed().fixture("rss-thanhnien-20261106").path.read_bytes()
    path = tmp_path / "thanhnien.jsonl"
    scraper_output.write(path, rss.split_feed(body))
    assert ingest_output(conn, THANHNIEN, path, fetched_at=FETCHED_AT).new == 50
    yield conn
    admin_conn.execute(
        "TRUNCATE ingest.comment_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs, ingest.source_state RESTART IDENTITY CASCADE"
    )


def written_by_old_parser(admin_conn, external_id: str, title: str) -> None:
    row = admin_conn.execute(
        "SELECT text FROM ingest.raw_items WHERE source_id = %s AND external_id = %s",
        (THANHNIEN.id, external_id),
    ).fetchone()
    admin_conn.execute(
        "UPDATE ingest.raw_items SET title = %s, content_hash = %s"
        " WHERE source_id = %s AND external_id = %s",
        (title, envelope.content_hash(title, row[0]), THANHNIEN.id, external_id),
    )


def versions(conn, external_id: str):
    return conn.execute(
        "SELECT version, title, fetched_at FROM ingest.raw_items"
        " WHERE source_id = %s AND external_id = %s ORDER BY version",
        (THANHNIEN.id, external_id),
    ).fetchall()


def test_replay_after_a_parser_fix_versions_only_the_changed_item(ingest, admin_conn):
    written_by_old_parser(admin_conn, HOAN_ID, OLD_PARSER_TITLE)

    result = replay(ingest, THANHNIEN, since=LONG_AGO)

    assert (result.replayed, result.new, result.versioned, result.unchanged,
            result.invalid, result.skipped) == (50, 0, 1, 49, 0, 0)
    assert versions(ingest, HOAN_ID) == [
        (1, OLD_PARSER_TITLE, FETCHED_AT),
        (2, FIXED_TITLE, FETCHED_AT),
    ]
    assert ingest.execute(
        "SELECT count(*) FROM ingest.raw_items WHERE source_id = %s", (THANHNIEN.id,)
    ).fetchone() == (51,)


def test_replaying_twice_changes_nothing_the_second_time(ingest, admin_conn):
    written_by_old_parser(admin_conn, HOAN_ID, OLD_PARSER_TITLE)
    replay(ingest, THANHNIEN, since=LONG_AGO)

    again = replay(ingest, THANHNIEN, since=LONG_AGO)

    assert (again.replayed, again.versioned, again.unchanged) == (50, 0, 50)


def test_items_whose_payload_was_removed_are_skipped_not_errors(ingest, admin_conn):
    written_by_old_parser(admin_conn, HOAN_ID, OLD_PARSER_TITLE)
    admin_conn.execute(
        "UPDATE ingest.raw_items SET payload = NULL WHERE source_id = %s AND external_id = %s",
        (THANHNIEN.id, HOAN_ID),
    )

    result = replay(ingest, THANHNIEN, since=LONG_AGO)

    assert (result.replayed, result.versioned, result.unchanged, result.invalid,
            result.skipped) == (49, 0, 49, 0, 1)
    assert versions(ingest, HOAN_ID) == [(1, OLD_PARSER_TITLE, FETCHED_AT)]
    assert ingest.execute("SELECT count(*) FROM ingest.ingest_errors").fetchone() == (0,)


def test_only_items_first_seen_since_the_given_time_are_replayed(ingest, admin_conn):
    written_by_old_parser(admin_conn, HOAN_ID, OLD_PARSER_TITLE)
    stored_at = ingest.execute("SELECT max(first_seen_at) FROM ingest.raw_items").fetchone()[0]

    result = replay(ingest, THANHNIEN, since=stored_at + timedelta(seconds=1))

    assert (result.replayed, result.versioned, result.skipped) == (0, 0, 0)
    assert len(versions(ingest, HOAN_ID)) == 1


# --- parser fixes to envelope fields; engagement stays -------------------------------


def envelope_of(conn, external_id: str):
    return conn.execute(
        "SELECT url, published_at, published_at_estimated, author_label, media_urls, fetched_at"
        " FROM ingest.raw_items WHERE source_id = %s AND external_id = %s",
        (THANHNIEN.id, external_id),
    ).fetchone()


def test_replay_applies_parser_fixes_to_envelope_fields_in_place(ingest, admin_conn):
    before = envelope_of(ingest, HOAN_ID)
    # As an older parser wrote it: wrong date, flagged estimated, no images, tracking in the url.
    admin_conn.execute(
        "UPDATE ingest.raw_items SET url = url || '?utm_source=rss', published_at = %s,"
        " published_at_estimated = true, author_label = NULL, media_urls = '{}'"
        " WHERE source_id = %s AND external_id = %s",
        (LONG_AGO, THANHNIEN.id, HOAN_ID),
    )

    result = replay(ingest, THANHNIEN, since=LONG_AGO)

    assert (result.replayed, result.versioned, result.refreshed, result.unchanged) == (50, 0, 1, 49)
    assert envelope_of(ingest, HOAN_ID) == before
    assert len(versions(ingest, HOAN_ID)) == 1
    # The second pass finds nothing left to fix.
    again = replay(ingest, THANHNIEN, since=LONG_AGO)
    assert (again.refreshed, again.unchanged) == (0, 50)


def test_replay_leaves_engagement_and_fetch_time_alone(ingest, tmp_path):
    posts = raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path)[:3]
    first = [{**post, "comments_count": 1, "share_count": 2} for post in posts]
    later = [{**post, "comments_count": 40, "share_count": 50} for post in posts]
    ingest_output(ingest, VTV24, write_output(tmp_path / "a.jsonl", first), fetched_at=FETCHED_AT)
    fetched_later = FETCHED_AT + timedelta(hours=1)
    ingest_output(ingest, VTV24, write_output(tmp_path / "b.jsonl", later), fetched_at=fetched_later)

    result = replay(ingest, VTV24, since=LONG_AGO)

    assert (result.replayed, result.versioned, result.refreshed, result.unchanged) == (3, 0, 0, 3)
    assert ingest.execute(
        "SELECT DISTINCT engagement, fetched_at FROM ingest.raw_items WHERE source_id = %s",
        (VTV24.id,),
    ).fetchall() == [({"comments": 40, "shares": 50}, fetched_later)]


def test_replay_keeps_an_estimated_time_from_the_first_fetch(ingest, tmp_path):
    # A post with no creation time is dated by its first fetch. Later fetches move only
    # fetched_at, and replay must not move the estimate along with it.
    post = raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path)[0]
    out = write_output(tmp_path / "a.jsonl", [{**post, "creation_time": None}])
    ingest_output(ingest, VTV24, out, fetched_at=FETCHED_AT)
    ingest_output(ingest, VTV24, out, fetched_at=FETCHED_AT + timedelta(hours=1))

    result = replay(ingest, VTV24, since=LONG_AGO)

    assert (result.refreshed, result.unchanged) == (0, 1)
    assert ingest.execute(
        "SELECT published_at, published_at_estimated FROM ingest.raw_items WHERE source_id = %s",
        (VTV24.id,),
    ).fetchone() == (FETCHED_AT, True)


# --- range ----------------------------------------------------------------------------


def test_an_until_before_the_latest_version_does_not_replay_a_superseded_payload(
    ingest, admin_conn, tmp_path
):
    # v1 as an older parser wrote it, then a v2 with edited content, stored later.
    written_by_old_parser(admin_conn, HOAN_ID, OLD_PARSER_TITLE)
    items = rss.split_feed(corpus.committed().fixture("rss-thanhnien-20261106").path.read_bytes())
    [item] = [i for i in items if HOAN_ID in i["xml"]]
    edited = {"xml": item["xml"].replace("hơn 16 tỉ", "hơn 16 tỉ đồng")}
    assert edited["xml"] != item["xml"]
    out = tmp_path / "edited.jsonl"
    scraper_output.write(out, [edited])
    assert ingest_output(ingest, THANHNIEN, out, fetched_at=FETCHED_AT).versioned == 1
    stored_at = ingest.execute("SELECT max(first_seen_at) FROM ingest.raw_items").fetchone()[0]
    until = stored_at + timedelta(days=1)
    admin_conn.execute(
        "UPDATE ingest.raw_items SET first_seen_at = %s + interval '2 days'"
        " WHERE source_id = %s AND external_id = %s AND version = 2",
        (stored_at, THANHNIEN.id, HOAN_ID),
    )

    result = replay(ingest, THANHNIEN, since=LONG_AGO, until=until)

    # Its latest version is out of range, so the item is out of range: the other 49 are in.
    assert (result.replayed, result.versioned) == (49, 0)
    assert [v for v, _, _ in versions(ingest, HOAN_ID)] == [1, 2]
    assert versions(ingest, HOAN_ID)[0][1] == OLD_PARSER_TITLE


# --- the per-source lock --------------------------------------------------------------


def test_replay_refuses_while_a_job_for_the_source_is_running(ingest, role_conn, admin_conn, tmp_path):
    written_by_old_parser(admin_conn, HOAN_ID, OLD_PARSER_TITLE)
    release = tmp_path / "release"
    empty = tmp_path / "empty.jsonl"
    scraper_output.write(empty, [])
    spec = ScraperSpec(
        command=(sys.executable, str(FAKE_SCRAPER), "--replay", str(empty), "--wait-for", str(release)),
        timeout_seconds=20,
    )
    other = role_conn("ingest_writer")
    clock = lambda: FETCHED_AT
    finished = {}

    def slow_job():
        finished["result"] = run_job(other, THANHNIEN, clock=clock, lock_dir=tmp_path, scraper=spec)

    thread = threading.Thread(target=slow_job)
    thread.start()
    try:
        deadline = time.monotonic() + 20
        while ingest.execute("SELECT count(*) FROM ingest.fetch_runs").fetchone() == (0,):
            assert time.monotonic() < deadline, "the job never started"
            time.sleep(0.02)
        with pytest.raises(ReplayLocked, match=THANHNIEN.id):
            replay(ingest, THANHNIEN, since=LONG_AGO, lock_dir=tmp_path)
    finally:
        release.touch()
        thread.join(timeout=30)

    assert finished["result"].outcome == "ok"
    assert len(versions(ingest, HOAN_ID)) == 1
    # Once the job has finished, replay runs.
    assert replay(ingest, THANHNIEN, since=LONG_AGO, lock_dir=tmp_path).versioned == 1


def test_the_replay_command_exits_1_with_a_clear_message_when_the_source_is_locked(
    ingest, migrated_db, tmp_path, monkeypatch, capsys
):
    monkeypatch.setenv("DATABASE_INGEST_URL", migrated_db["admin_url"])
    monkeypatch.setenv("OBSERVE_LOCK_DIR", str(tmp_path))
    argv = ["--source", THANHNIEN.id, "--since", "2026-01-01", "--sources", str(REPO_ROOT / "config" / "sources.yaml")]

    with source_lock(tmp_path, THANHNIEN.id) as held:
        assert held
        assert replay_main(argv) == 1

    assert "a job for this source is running" in capsys.readouterr().err
    assert replay_main(argv) == 0
    assert "unchanged=50" in capsys.readouterr().out
