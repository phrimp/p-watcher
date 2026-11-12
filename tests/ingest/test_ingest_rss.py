"""Seam 1 (ingestion spec, Testing Decisions): saved raw scraper output for a source →
inbox rows and ingest errors, in a migrated database.

The scraper output files are built from the committed RSS recordings (corpus/rss, see
corpus/manifest.yaml for each feed's quirks) with the scraper-side helpers the RSS
scraper program uses. Every expected value below was copied by hand from the XML.
"""

from __future__ import annotations

import json
from datetime import datetime, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import registry, scraper_output
from observe.ingest.platforms import rss
from observe.ingest.runner import ingest_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
FETCHED_AT = datetime(2026, 11, 6, 3, 56, 46, tzinfo=timezone.utc)

ROW_COLUMNS = (
    "schema_version, source_id, item_kind, external_id, parent_external_id, url, title,"
    " text, published_at, published_at_estimated, author_label, engagement, media_urls,"
    " fetched_at, version"
)


@pytest.fixture
def ingest(admin_conn, role_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute(
        "TRUNCATE ingest.context_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs RESTART IDENTITY CASCADE"
    )


def feed_output(tmp_path: Path, fixture_id: str, name: str = "out.jsonl") -> Path:
    """The scraper output the RSS scraper writes for a recorded feed body."""
    body = corpus.committed().fixture(fixture_id).path.read_bytes()
    path = tmp_path / name
    scraper_output.write(path, rss.split_feed(body))
    return path


def run(conn, source_id: str, path: Path, fetched_at: datetime = FETCHED_AT):
    return ingest_output(conn, registry.get_source(SOURCES, source_id), path, fetched_at=fetched_at)


def rows(conn, source_id: str):
    cur = conn.execute(
        f"SELECT {ROW_COLUMNS} FROM ingest.raw_items WHERE source_id = %s ORDER BY id",
        (source_id,),
    )
    names = [c.name for c in cur.description]
    return [dict(zip(names, r)) for r in cur.fetchall()]


def utc(text: str) -> datetime:
    return datetime.fromisoformat(text)


VNE = "rss.vnexpress.thoi-su"
VNE_FIRST_URL = (
    "https://vnexpress.net/tong-bi-thu-chu-tich-nuoc-chuan-bi-co-so-nghien-cuu-sua-doi-"
    "tong-the-hien-phap-5141435.html"
)


def test_vnexpress_feed_becomes_one_inbox_row_per_item(ingest, tmp_path):
    result = run(ingest, VNE, feed_output(tmp_path, "rss-vnexpress-20261106"))

    assert (result.seen, result.new, result.versioned, result.unchanged, result.invalid) == (
        60, 60, 0, 0, 0,
    )
    got = rows(ingest, VNE)
    assert len(got) == 60
    assert got[0] == {
        "schema_version": 1,
        "source_id": VNE,
        "item_kind": "post",
        "external_id": VNE_FIRST_URL,
        "parent_external_id": None,
        "url": VNE_FIRST_URL,
        "title": "Tổng Bí thư, Chủ tịch nước: Chuẩn bị cơ sở nghiên cứu sửa đổi tổng thể Hiến pháp",
        "text": (
            "Tổng Bí thư, Chủ tịch nước Tô Lâm yêu cầu tổng kết việc thi hành Hiến pháp năm "
            "2013, chuẩn bị cơ sở lý luận và thực tiễn để nghiên cứu, đề xuất sửa đổi tổng "
            "thể Hiến pháp."
        ),
        "published_at": utc("2026-11-06T03:02:37+00:00"),
        "published_at_estimated": False,
        "author_label": "VnExpress",
        "engagement": {},
        "media_urls": [
            "https://i1-vnexpress.vnecdn.net/2026/11/06/2aoboraee8h4dn9v5c05rquycynwwx-8946-"
            "2758-1793934122.jpg?w=1200&h=0&q=100&dpr=1&fit=crop&s=g0-DkNWkWxz6nJr9WwceLg"
        ],
        "fetched_at": FETCHED_AT,
        "version": 1,
    }
    assert ingest.execute("SELECT count(*) FROM ingest.ingest_errors").fetchone() == (0,)


def one(conn, source_id: str, external_id: str, columns: str = ROW_COLUMNS):
    cur = conn.execute(
        f"SELECT {columns} FROM ingest.raw_items WHERE source_id = %s AND external_id = %s"
        " ORDER BY version",
        (source_id, external_id),
    )
    names = [c.name for c in cur.description]
    return [dict(zip(names, r)) for r in cur.fetchall()]


def test_tuoitre_us_dates_with_narrow_space_are_vietnam_time_and_no_journalist_name(ingest, tmp_path):
    # <pubDate>11/6/2026 10:44:00 AM</pubDate>, <author>THÀNH CHUNG⭐</author>
    run(ingest, "rss.tuoitre.thoi-su", feed_output(tmp_path, "rss-tuoitre-20261106"))

    [row] = one(
        ingest, "rss.tuoitre.thoi-su",
        "https://tuoitre.vn/tong-bi-thu-chu-tich-nuoc-chuan-bi-co-so-ly-luan-va-thuc-tien-de-"
        "nghien-cuu-de-xuat-sua-doi-tong-the-hien-phap-100261106091112098.htm",
    )
    assert row["published_at"] == utc("2026-11-06T03:44:00+00:00")
    assert row["published_at_estimated"] is False
    assert row["author_label"] == "Tuổi Trẻ"
    assert row["media_urls"] == [
        "https://cdn2.tuoitre.vn/thumb_w/1200/471584752817336320/2026/11/6/tbt-ctn-"
        "1793927666836229464595-20-185-716-1298-crop-17939367381352088621673.jpg"
    ]
    assert ingest.execute(
        "SELECT count(*) FROM ingest.raw_items WHERE source_id = 'rss.tuoitre.thoi-su'"
        " AND (author_label <> 'Tuổi Trẻ' OR published_at_estimated)"
    ).fetchone() == (0,)


def test_thanhnien_double_escaped_titles_and_two_digit_years(ingest, tmp_path):
    # <title>Cựu Thứ trưởng Nguyễn B&aacute; Hoan hầu t&ograve;a ph&uacute;c thẩm ...</title>
    # <pubDate>Fri, 06 Nov 26 10:49:00 +0700</pubDate>
    result = run(ingest, "rss.thanhnien.thoi-su", feed_output(tmp_path, "rss-thanhnien-20261106"))
    assert (result.new, result.invalid) == (50, 0)

    [row] = one(
        ingest, "rss.thanhnien.thoi-su",
        "https://thanhnien.vn/cuu-thu-truong-nguyen-ba-hoan-hau-toa-phuc-tham-vu-nhan-hoi-lo-"
        "hon-16-ti-18526110610381486.htm",
    )
    assert row["title"] == "Cựu Thứ trưởng Nguyễn Bá Hoan hầu tòa phúc thẩm vụ nhận hối lộ hơn 16 tỉ"
    assert row["text"] == (
        "Tòa phúc thẩm xét kháng cáo của cựu Thứ trưởng Bộ LĐ-TB-XH Nguyễn Bá Hoan trong vụ "
        "nhận hối lộ hơn 16 tỉ đồng từ doanh nghiệp xuất khẩu lao động."
    )
    assert row["published_at"] == utc("2026-11-06T03:49:00+00:00")
    # No entity survives in any title or text of the feed.
    assert ingest.execute(
        "SELECT count(*) FROM ingest.raw_items WHERE source_id = 'rss.thanhnien.thoi-su'"
        " AND (title ~ '&(#[0-9]+|[a-z]+);' OR text ~ '&(#[0-9]+|[a-z]+);')"
    ).fetchone() == (0,)


def test_nld_two_digit_zone_and_the_dead_feed_is_disabled(ingest, tmp_path):
    # <pubDate>Tue, 30 Jun 2026 21:21:00 +07</pubDate>: '+07' is seven hours, not minutes.
    run(ingest, "rss.nld.thoi-su", feed_output(tmp_path, "rss-nld-20261106"))

    [row] = one(
        ingest, "rss.nld.thoi-su",
        "https://tuoitre.vn/nld/cuu-can-bo-xa-xot-xa-khi-mo-con-bi-di-doi-da-nang-giao-thanh-"
        "tra-vao-cuoc-196260630210851313.htm",
    )
    assert row["published_at"] == utc("2026-06-30T14:21:00+00:00")
    assert row["author_label"] == "Người Lao Động"
    # The feed is frozen since 2026-06-30 (corpus manifest), so no cron line polls it.
    assert registry.get_source(SOURCES, "rss.nld.thoi-su").enabled is False


def test_sggp_zone_with_colon_related_headlines_and_nbsp_are_cleaned(ingest, tmp_path):
    run(ingest, "rss.sggp.thoi-su", feed_output(tmp_path, "rss-sggp-20261106"))

    # <pubDate>Thu, 05 Nov 2026 18:57:39 +07:00</pubDate>; three related headlines follow </p>.
    [first] = one(
        ingest, "rss.sggp.thoi-su",
        "https://www.sggp.org.vn/bat-2-doi-tuong-trong-vu-dam-chet-nguoi-sau-mau-thuan-an-nhau-"
        "post880242.html",
    )
    assert first["published_at"] == utc("2026-11-05T11:57:39+00:00")
    assert first["text"] == (
        'Công an TPHCM vừa bắt giữ Danh Thới và Lý Của để điều tra tội "Giết người" sau vụ xô '
        "xát làm một người tử vong, 2 người bị thương xảy ra ở xã Nhà Bè."
    )
    # '...tháng 10.&nbsp;Thiếu tướng...'
    [nbsp] = one(
        ingest, "rss.sggp.thoi-su",
        "https://www.sggp.org.vn/lam-ro-duong-day-lua-dao-truc-tuyen-lien-quan-113-nguoi-nuoc-"
        "ngoai-post879999.html",
    )
    assert nbsp["published_at"] == utc("2026-11-04T07:59:22+00:00")
    assert nbsp["text"] == (
        "Trưa 4-11 tại Hà Nội, Văn phòng Chính phủ tổ chức họp báo Chính phủ thường kỳ tháng "
        "10. Thiếu tướng Nguyễn Quốc Toản, Chánh Văn phòng, người phát ngôn Bộ Công an thông "
        "tin thêm về vụ án lừa đảo trực tuyến xuyên quốc gia liên quan đến nhóm tội phạm nước "
        "ngoài."
    )
    assert ingest.execute(
        "SELECT count(*) FROM ingest.raw_items WHERE source_id = 'rss.sggp.thoi-su'"
        " AND (text LIKE '%%Thanh niên vi phạm nồng độ cồn%%' OR text ~ '[ <>]')"
    ).fetchone() == (0,)


def test_an_empty_response_is_no_items_and_no_errors(ingest, tmp_path):
    # NLĐ sometimes served an empty body: the scraper reports "source unavailable" (exit 4)
    # and writes nothing.
    with pytest.raises(rss.FeedError, match="empty"):
        rss.split_feed(b"\r\n")
    empty = tmp_path / "empty.jsonl"
    empty.write_text("", encoding="utf-8")

    result = run(ingest, "rss.nld.thoi-su", empty)

    assert (result.seen, result.new, result.invalid, result.has_cursor) == (0, 0, 0, False)
    assert ingest.execute("SELECT count(*) FROM ingest.raw_items").fetchone() == (0,)
    assert ingest.execute("SELECT count(*) FROM ingest.ingest_errors").fetchone() == (0,)


def test_fetching_the_same_feed_again_updates_in_place(ingest, tmp_path):
    out = feed_output(tmp_path, "rss-vnexpress-20261106")
    run(ingest, VNE, out)
    later = datetime(2026, 11, 6, 4, 16, 46, tzinfo=timezone.utc)

    result = run(ingest, VNE, out, fetched_at=later)

    assert (result.seen, result.new, result.versioned, result.unchanged) == (60, 0, 0, 60)
    [row] = one(ingest, VNE, VNE_FIRST_URL, "version, fetched_at")
    assert row == {"version": 1, "fetched_at": later}
    assert ingest.execute("SELECT count(*) FROM ingest.raw_items").fetchone() == (60,)


def test_an_edited_title_is_the_next_version_and_the_old_one_stays(ingest, tmp_path):
    run(ingest, VNE, feed_output(tmp_path, "rss-vnexpress-20261106"))
    # The outlet shortens the headline of the first item (simulated edit of the real item).
    body = corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes()
    first = rss.split_feed(body)[0]
    edited = {"xml": first["xml"].replace(
        "Chuẩn bị cơ sở nghiên cứu sửa đổi tổng thể Hiến pháp", "Nghiên cứu sửa đổi Hiến pháp"
    )}
    assert edited != first
    out = tmp_path / "edited.jsonl"
    scraper_output.write(out, [edited])

    result = run(ingest, VNE, out)

    assert (result.new, result.versioned, result.unchanged) == (0, 1, 0)
    assert [(r["version"], r["title"]) for r in one(ingest, VNE, VNE_FIRST_URL)] == [
        (1, "Tổng Bí thư, Chủ tịch nước: Chuẩn bị cơ sở nghiên cứu sửa đổi tổng thể Hiến pháp"),
        (2, "Tổng Bí thư, Chủ tịch nước: Nghiên cứu sửa đổi Hiến pháp"),
    ]
    # Fetching the edited item again changes nothing.
    assert run(ingest, VNE, out).unchanged == 1


def test_unreadable_lines_and_unusable_items_become_ingest_errors(ingest, tmp_path):
    out = feed_output(tmp_path, "rss-vnexpress-20261106")
    lines = out.read_text(encoding="utf-8").splitlines()
    # Second item without <link>/<guid>; the last line cut off as by a scraper timeout.
    no_link = json.loads(lines[1])
    no_link["item"]["xml"] = no_link["item"]["xml"].split("<link>")[0] + "</item>"
    assert "<link>" not in no_link["item"]["xml"] and "<guid>" not in no_link["item"]["xml"]
    truncated = lines[-1][:80]
    lines[1] = json.dumps(no_link, ensure_ascii=False)
    lines[-1] = truncated
    out.write_text("\n".join(lines), encoding="utf-8")

    result = run(ingest, VNE, out)

    assert (result.seen, result.new, result.invalid) == (60, 58, 2)
    errors = ingest.execute(
        "SELECT run_id, source_id, raw_content, reason FROM ingest.ingest_errors ORDER BY id"
    ).fetchall()
    assert [(e[0], e[1], e[2]) for e in errors] == [
        (None, VNE, lines[1]),
        (None, VNE, truncated),
    ]
    assert errors[0][3] == "adapt: rss item has no <link>"
    assert errors[1][3].startswith("line 60: not valid JSON")


def test_an_envelope_that_breaks_the_published_schema_is_an_ingest_error(ingest, tmp_path):
    # The first VnExpress item with a site-relative link and guid (simulated feed bug).
    body = corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes()
    first = rss.split_feed(body)[0]
    relative = {"xml": first["xml"].replace("https://vnexpress.net/tong-bi-thu", "/tong-bi-thu")}
    assert "<link>/tong-bi-thu" in relative["xml"]
    out = tmp_path / "relative.jsonl"
    scraper_output.write(out, [relative])

    result = run(ingest, VNE, out)

    assert (result.seen, result.new, result.invalid) == (1, 0, 1)
    [(reason,)] = ingest.execute("SELECT reason FROM ingest.ingest_errors").fetchall()
    assert reason.startswith("envelope: $.url: '/tong-bi-thu-chu-tich-nuoc")
    assert ingest.execute("SELECT count(*) FROM ingest.raw_items").fetchone() == (0,)


def test_the_next_cursor_is_returned_with_the_counts(ingest, tmp_path):
    out = tmp_path / "out.jsonl"
    body = corpus.committed().fixture("rss-vnexpress-20261106").path.read_bytes()
    scraper_output.write(out, rss.split_feed(body)[:2], cursor="5141338")

    result = run(ingest, VNE, out)

    assert (result.seen, result.new, result.has_cursor, result.cursor) == (2, 2, True, "5141338")


def test_each_item_offers_its_article_as_context(ingest, tmp_path):
    # docs/specs/context-requests.md: the feed only summarizes; the article is the offer.
    run(ingest, VNE, feed_output(tmp_path, "rss-vnexpress-20261106"))
    offers = ingest.execute(
        "SELECT context_offers FROM ingest.raw_items WHERE source_id = %s ORDER BY id LIMIT 1", (VNE,)
    ).fetchone()[0]
    assert offers == [{"target": {"url": VNE_FIRST_URL}, "produces": "article"}]
