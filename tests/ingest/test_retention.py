"""Payload retention (ingestion spec, Schema "raw_items"; user story 40): payloads older
than 30 days are removed, the envelope stays. Driven by a fake clock over the inbox
filled from the committed vnexpress recording (60 items)."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import registry, scraper_output
from observe.ingest.platforms import rss
from observe.ingest.replay import replay
from observe.ingest.retention import remove_old_payloads
from observe.ingest.runner import ingest_output

REPO_ROOT = Path(__file__).resolve().parents[2]
VNE = registry.get_source(registry.load_sources(REPO_ROOT / "sources.yaml"), "rss.vnexpress.thoi-su")
FETCHED_AT = datetime(2026, 11, 6, 3, 56, 46, tzinfo=timezone.utc)
VNE_FIRST_URL = (
    "https://vnexpress.net/tong-bi-thu-chu-tich-nuoc-chuan-bi-co-so-nghien-cuu-sua-doi-"
    "tong-the-hien-phap-5141435.html"
)


@pytest.fixture
def stored_at(admin_conn, role_conn, tmp_path):
    """Ingests the recording; returns when its rows were stored."""
    conn = role_conn("ingest_writer")
    body = corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes()
    path = tmp_path / "vne.jsonl"
    scraper_output.write(path, rss.split_feed(body))
    assert ingest_output(conn, VNE, path, fetched_at=FETCHED_AT).new == 60
    yield conn.execute("SELECT max(first_seen_at) FROM ingest.raw_items").fetchone()[0]
    admin_conn.execute(
        "TRUNCATE ingest.comment_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs RESTART IDENTITY CASCADE"
    )


def payload_count(conn):
    return conn.execute(
        "SELECT count(*) FROM ingest.raw_items WHERE payload IS NOT NULL"
    ).fetchone()[0]


def test_payloads_younger_than_30_days_are_kept(stored_at, role_conn):
    conn = role_conn("ingest_writer")

    removed = remove_old_payloads(conn, now=stored_at + timedelta(days=30) - timedelta(seconds=1))

    assert removed == 0
    assert payload_count(conn) == 60


def test_payloads_older_than_30_days_are_removed_and_the_envelope_kept(stored_at, role_conn):
    conn = role_conn("ingest_writer")

    removed = remove_old_payloads(conn, now=stored_at + timedelta(days=30, seconds=1))

    assert removed == 60
    assert payload_count(conn) == 0
    assert conn.execute(
        "SELECT title, url, published_at, version FROM ingest.raw_items WHERE external_id = %s",
        (VNE_FIRST_URL,),
    ).fetchone() == (
        "Tổng Bí thư, Chủ tịch nước: Chuẩn bị cơ sở nghiên cứu sửa đổi tổng thể Hiến pháp",
        VNE_FIRST_URL,
        datetime(2026, 11, 6, 3, 2, 37, tzinfo=timezone.utc),
        1,
    )
    # Running again the next day finds nothing left to remove.
    assert remove_old_payloads(conn, now=stored_at + timedelta(days=31)) == 0
    # Replay over the range now has nothing to parse: every item is skipped.
    result = replay(conn, VNE, since=stored_at - timedelta(days=1))
    assert (result.replayed, result.skipped, result.invalid) == (0, 60, 0)
