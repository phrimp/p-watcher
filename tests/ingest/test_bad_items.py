"""Seam 1 (ingestion spec, Testing Decisions): one bad item never costs the rest of the run.

Each test takes a real recording (the VnExpress feed, the VTV24 timeline) and alters
one item to carry a specific malformed value.
"""

from __future__ import annotations

import json
import re
from collections.abc import Callable
from datetime import datetime, timezone
from pathlib import Path

import psycopg
import pytest

from observe import corpus
from observe.ingest import registry, scraper_output
from observe.ingest.platforms import rss
from observe.ingest.runner import ingest_output, ingest_raw_items
from observe.ingest.scraper_output import RawItem

from facebook_captures import raw_items, write_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "sources.yaml")
VNE = registry.get_source(SOURCES, "rss.vnexpress.thoi-su")
VTV24 = registry.get_source(SOURCES, "fb.tintucvtv24")
FETCHED_AT = datetime(2026, 11, 6, 3, 56, 46, tzinfo=timezone.utc)


@pytest.fixture
def ingest(admin_conn, role_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute(
        "TRUNCATE ingest.comment_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs RESTART IDENTITY CASCADE"
    )


def altered_feed(tmp_path: Path, alter: Callable[[str], str]) -> Path:
    """The VnExpress recording (60 items) with its second item altered."""
    items = rss.split_feed(corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes())
    altered = alter(items[1]["xml"])
    assert altered != items[1]["xml"]
    items[1] = {"xml": altered}
    out = tmp_path / "altered.jsonl"
    scraper_output.write(out, items)
    return out


def vtv24_items() -> list[dict]:
    """The VTV24 timeline (15 posts)."""
    return raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path)


def error_rows(conn):
    return conn.execute("SELECT raw_content, reason FROM ingest.ingest_errors ORDER BY id").fetchall()


def test_a_link_urlsplit_rejects_becomes_an_ingest_error(ingest, tmp_path):
    def bad_link(xml: str) -> str:
        xml = re.sub(r"<guid[^>]*>.*?</guid>", "", xml)
        return re.sub(r"<link>.*?</link>", "<link>http://[bad</link>", xml)

    result = ingest_output(ingest, VNE, altered_feed(tmp_path, bad_link), fetched_at=FETCHED_AT)

    assert (result.seen, result.new, result.invalid) == (60, 59, 1)
    [(_, reason)] = error_rows(ingest)
    assert reason.startswith("adapt: ValueError")


def test_a_us_style_date_that_does_not_exist_is_estimated_like_any_unreadable_date(ingest, tmp_path):
    # The shape of Tuổi Trẻ's dates with impossible values. parse_pub_date promises None
    # for a date it cannot read, and the article itself is fine.
    out = altered_feed(
        tmp_path,
        lambda xml: re.sub(r"<pubDate>.*?</pubDate>", "<pubDate>13/45/2026 10:00:00 AM</pubDate>", xml),
    )

    result = ingest_output(ingest, VNE, out, fetched_at=FETCHED_AT)

    assert (result.seen, result.new, result.invalid) == (60, 60, 0)
    assert ingest.execute(
        "SELECT published_at FROM ingest.raw_items WHERE published_at_estimated"
    ).fetchall() == [(FETCHED_AT,)]


def test_a_creation_time_too_large_for_a_date_becomes_an_ingest_error(ingest, tmp_path):
    items = vtv24_items()
    items[1] = {**items[1], "creation_time": 10**30}
    out = write_output(tmp_path / "out.jsonl", items)

    result = ingest_output(ingest, VTV24, out, fetched_at=FETCHED_AT)

    assert (result.seen, result.new, result.invalid) == (15, 14, 1)
    [(_, reason)] = error_rows(ingest)
    assert reason.startswith("adapt: OverflowError")


def test_nul_characters_are_stripped_from_text_and_payload(ingest, tmp_path):
    items = vtv24_items()
    post_id, text = items[1]["id"], items[1]["text"]
    items[1] = {**items[1], "text": text[:10] + "\x00" + text[10:]}
    out = write_output(tmp_path / "out.jsonl", items)

    result = ingest_output(ingest, VTV24, out, fetched_at=FETCHED_AT)

    assert (result.new, result.invalid) == (15, 0)
    assert ingest.execute(
        "SELECT text, payload->>'text' FROM ingest.raw_items WHERE external_id = %s", (post_id,)
    ).fetchone() == (" ".join(text.split()), text)


def test_a_value_the_database_rejects_becomes_an_ingest_error(ingest, tmp_path):
    items = vtv24_items()
    # A NUL in the post id passes normalization and the schema; Postgres text refuses it.
    items[1] = {**items[1], "id": items[1]["id"] + "\x00x"}
    out = write_output(tmp_path / "out.jsonl", items)

    result = ingest_output(ingest, VTV24, out, fetched_at=FETCHED_AT)

    assert (result.seen, result.new, result.invalid) == (15, 14, 1)
    [(_, reason)] = error_rows(ingest)
    assert reason.startswith("store: ")


def test_a_bad_line_holding_a_raw_nul_is_still_recorded(ingest, tmp_path):
    out = tmp_path / "out.jsonl"
    out.write_text('{"item": \x00 cut off\n', encoding="utf-8")

    result = ingest_output(ingest, VNE, out, fetched_at=FETCHED_AT)

    assert (result.seen, result.invalid) == (1, 1)
    [(raw, reason)] = error_rows(ingest)
    assert raw == '{"item":  cut off'
    assert "not valid JSON" in reason


def test_a_lost_database_connection_fails_the_run_instead_of_becoming_item_errors(ingest, admin_conn):
    items = vtv24_items()
    backend = ingest.info.backend_pid

    def entries():
        yield RawItem(items[0], json.dumps(items[0]))
        admin_conn.execute("SELECT pg_terminate_backend(%s)", (backend,))
        yield RawItem(items[1], json.dumps(items[1]))

    with pytest.raises(psycopg.OperationalError):
        ingest_raw_items(ingest, VTV24, entries(), fetched_at=FETCHED_AT)

    assert admin_conn.execute("SELECT count(*) FROM ingest.raw_items").fetchone() == (1,)
    assert admin_conn.execute("SELECT count(*) FROM ingest.ingest_errors").fetchone() == (0,)


def test_one_media_url_with_whitespace_is_dropped_and_the_article_kept(ingest, tmp_path):
    good = "https://i1-vnexpress.vnecdn.net/2026/11/06/good.jpg"
    bad = "https://i1-vnexpress.vnecdn.net/2026/11/06/bad name.jpg"
    enclosures = (
        f'<enclosure url="{bad}" type="image/jpeg" /><enclosure url="{good}" type="image/jpeg" />'
    )
    out = altered_feed(tmp_path, lambda xml: xml.replace("</item>", enclosures + "</item>"))

    result = ingest_output(ingest, VNE, out, fetched_at=FETCHED_AT)

    assert (result.new, result.invalid) == (60, 0)
    media = {
        url
        for (urls,) in ingest.execute("SELECT media_urls FROM ingest.raw_items").fetchall()
        for url in urls
    }
    assert good in media and bad not in media
