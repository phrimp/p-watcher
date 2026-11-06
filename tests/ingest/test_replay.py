"""Replay (ingestion spec, "Replay"; user story 39): stored payloads for a source and
time range → parse + adapt again → ingest. Only changed content makes new versions.

The inbox is filled from the committed Thanh Niên recording (corpus/rss, manifest:
titles are double-escaped HTML). To stand for rows written by an older parser that
missed the second unescape, one row is set back to the title that parser produced
(the XML-decoded title, copied by hand from the recording); replay with today's
parser must turn it into a new version and leave the other 49 items alone.
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import envelope, registry, scraper_output
from observe.ingest.platforms import rss
from observe.ingest.replay import replay
from observe.ingest.runner import ingest_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "sources.yaml")
THANHNIEN = registry.get_source(SOURCES, "rss.thanhnien.thoi-su")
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
        " ingest.fetch_runs RESTART IDENTITY CASCADE"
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
