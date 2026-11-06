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
from observe.ingest.retention import main as retention_main
from observe.ingest.retention import remove_old_error_content, remove_old_payloads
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


# --- raw content kept with ingest errors ------------------------------------------------


@pytest.fixture
def error_stored_at(stored_at, role_conn, tmp_path):
    """Records one ingest error (a truncated line); returns when it was stored."""
    conn = role_conn("ingest_writer")
    path = tmp_path / "cut.jsonl"
    path.write_text('{"item": {"xml": "<item>\n', encoding="utf-8")
    assert ingest_output(conn, VNE, path, fetched_at=FETCHED_AT).invalid == 1
    return conn.execute("SELECT created_at FROM ingest.ingest_errors").fetchone()[0]


def error_row(conn):
    return conn.execute("SELECT source_id, raw_content, reason FROM ingest.ingest_errors").fetchone()


def test_raw_content_of_errors_younger_than_30_days_is_kept(error_stored_at, role_conn):
    conn = role_conn("ingest_writer")

    assert remove_old_error_content(conn, now=error_stored_at + timedelta(days=29)) == 0

    assert error_row(conn)[1] == '{"item": {"xml": "<item>'


def test_raw_content_of_errors_older_than_30_days_is_removed_and_the_reason_kept(
    error_stored_at, role_conn
):
    conn = role_conn("ingest_writer")

    assert remove_old_error_content(conn, now=error_stored_at + timedelta(days=30, seconds=1)) == 1

    source_id, raw, reason = error_row(conn)
    assert (source_id, raw) == (VNE.id, None)
    assert "not valid JSON" in reason
    assert remove_old_error_content(conn, now=error_stored_at + timedelta(days=31)) == 0


def test_the_retention_command_removes_old_payloads_and_old_error_content(
    error_stored_at, admin_conn, migrated_db, monkeypatch, capsys
):
    monkeypatch.setenv("DATABASE_INGEST_URL", migrated_db["admin_url"])
    admin_conn.execute("UPDATE ingest.ingest_errors SET created_at = now() - interval '31 days'")
    admin_conn.execute("UPDATE ingest.raw_items SET first_seen_at = now() - interval '31 days'")

    assert retention_main(["--sources", str(REPO_ROOT / "sources.yaml")]) == 0

    assert admin_conn.execute("SELECT count(*) FROM ingest.raw_items WHERE payload IS NOT NULL").fetchone() == (0,)
    assert error_row(admin_conn)[1] is None
    out = capsys.readouterr().out
    assert "removed 60 payloads" in out and "1 error" in out
