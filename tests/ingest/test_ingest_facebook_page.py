"""Seam 1 (ingestion spec, Testing Decisions) for the facebook_page platform: saved
scraper output for a page → inbox rows and ingest errors, in a migrated database.

The scraper output is built from the recorded page timelines (corpus/facebook_page and,
for the community pages, corpus-local/facebook_page) by ``facebook_captures``. Every
expected value below was copied by hand from the capture files.
"""

from __future__ import annotations

from datetime import datetime, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import registry
from observe.ingest.runner import ingest_output

from facebook_captures import raw_items, write_output

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES = registry.load_sources(REPO_ROOT / "config" / "sources.yaml")
FETCHED_AT = datetime(2026, 11, 4, 7, 27, 20, tzinfo=timezone.utc)  # the captures' write time

ROW_COLUMNS = (
    "schema_version, source_id, item_kind, external_id, parent_external_id, url, title,"
    " text, published_at, published_at_estimated, author_label, engagement, media_urls,"
    " fetched_at, version"
)

VTV24 = "fb.tintucvtv24"


@pytest.fixture
def ingest(admin_conn, role_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute(
        "TRUNCATE ingest.context_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs RESTART IDENTITY CASCADE"
    )


def committed_items(fixture_id: str) -> list[dict]:
    return raw_items(corpus.committed().fixture(fixture_id).path)


def run(conn, source_id: str, path: Path, fetched_at: datetime = FETCHED_AT):
    return ingest_output(conn, registry.get_source(SOURCES, source_id), path, fetched_at=fetched_at)


def rows(conn, source_id: str, where: str = "TRUE", params: tuple = ()):
    cur = conn.execute(
        f"SELECT {ROW_COLUMNS} FROM ingest.raw_items WHERE source_id = %s AND {where}"
        " ORDER BY id, version",
        (source_id, *params),
    )
    names = [c.name for c in cur.description]
    return [dict(zip(names, r)) for r in cur.fetchall()]


def utc(text: str) -> datetime:
    return datetime.fromisoformat(text)


def test_vtv24_timeline_becomes_one_inbox_row_per_post(ingest, tmp_path):
    path = write_output(tmp_path / "out.jsonl", committed_items("facebook_page-tintucvtv24-20261104"))

    result = run(ingest, VTV24, path)

    assert (result.seen, result.new, result.versioned, result.unchanged, result.invalid) == (
        15, 15, 0, 0, 0,
    )
    got = rows(ingest, VTV24)
    assert len(got) == 15
    assert got[0] == {
        "schema_version": 1,
        "source_id": VTV24,
        "item_kind": "post",
        "external_id": "1473668871635646",
        "parent_external_id": None,
        "url": "https://www.facebook.com/reel/2881349092259761/",
        "title": None,
        "text": (
            "Cả một cánh đồng dứa mọc lên giữa dải phân cách và hành lang giao thông của 1 tuyến "
            "đại lộ hàng nghìn tỷ. Vụ việc hy hữu này đang xảy ra tại Đại lộ Hoa Lư của tỉnh Ninh "
            "Bình, thu hút nhiều sự chú ý, quan tâm tranh luận của dư luận."
        ),
        "published_at": utc("2026-11-04T07:00:51+00:00"),
        "published_at_estimated": False,
        "author_label": "VTV24",
        "engagement": {},
        "media_urls": [],
        "fetched_at": FETCHED_AT,
        "version": 1,
    }
    assert ingest.execute("SELECT count(*) FROM ingest.ingest_errors").fetchone() == (0,)


def test_emoji_led_posts_and_a_live_video_post_keep_their_text(ingest, tmp_path):
    source = "fb.thongtinchinhphu"
    path = write_output(tmp_path / "out.jsonl", committed_items("facebook_page-thongtinchinhphu-20261104"))

    assert run(ingest, source, path).new == 15

    [fuel] = rows(ingest, source, "external_id = %s", ("1620277553470352",))
    assert (fuel["url"], fuel["text"]) == (
        "https://www.facebook.com/thongtinchinhphu/posts/"
        "pfbid02vSox5bSiN9cPCEyYusMAdy26XGweUBcGVfNSTfGFTU8W497QjUhQedwsVJgq28Pil",
        "⛽🛢️ Giá xăng và dầu diesel vừa đồng loạt giảm mạnh!",
    )
    [live] = rows(ingest, source, "external_id = %s", ("2039846316721562",))
    assert (live["url"], live["text"], live["published_at"], live["author_label"]) == (
        "https://www.facebook.com/thongtinchinhphu/videos/2039846316721562/",
        "Thông tin Chính phủ đã phát trực tiếp. 🔴TRỰC TIẾP: Gala nghệ thuật tổng kết và trao "
        'giải Cuộc thi sáng tạo Video/clip "Tổ quốc bình yên"',
        utc("2026-11-03T13:00:12+00:00"),
        "Thông tin Chính phủ",
    )


def test_near_duplicate_posts_stay_separate_items(ingest, tmp_path):
    # The same video title posted twice: once as a post, once as a reel with hashtags.
    source = "fb.cauduongvietnam"
    path = write_output(tmp_path / "out.jsonl", committed_items("facebook_page-cauduongvietnam-vn-20261104"))

    run(ingest, source, path)

    got = rows(ingest, source, "external_id IN ('1609620854510687', '1609580421181397')")
    assert [(r["external_id"], r["url"], r["text"]) for r in got] == [
        (
            "1609620854510687",
            "https://www.facebook.com/cauduongvietnam.vn/posts/"
            "pfbid027WRL6Fmi8PGUcqDQkmvjg5CqeyajGiWkd7urnbjjQTory2CHUcLZq6Pdfkn8f8kFl",
            "Cầu Đi Bộ Sông Sài Gòn Hoàn Thành: Bạn Chọn Thong Thả Đi Bộ Ngắm View Hay Đi Thang Máy?",
        ),
        (
            "1609580421181397",
            "https://www.facebook.com/reel/1864236194737882/",
            "Cầu Đi Bộ Sông Sài Gòn Hoàn Thành: Bạn Chọn Thong Thả Đi Bộ Ngắm View Hay Đi Thang "
            "Máy Cho Nhanh? #CauDiBoSongSaiGon #ChieuSangMyThuat #CauLaDuaNuoc "
            "#SaigonPedestrianBridge",
        ),
    ]


def test_fetching_the_timeline_again_with_new_counts_updates_engagement_in_place(ingest, tmp_path):
    items = committed_items("facebook_page-tintucvtv24-20261104")
    run(ingest, VTV24, write_output(tmp_path / "first.jsonl", items))
    # The next read of the same timeline: the newest post has gathered reactions,
    # comments and shares (in the library's timeline fields; the counts are chosen here).
    newest = {**items[0], "reactions": {"total": 1250, "breakdown": []}, "comments_count": 86,
              "share_count": 17}
    later = datetime(2026, 11, 4, 7, 37, 20, tzinfo=timezone.utc)

    result = run(ingest, VTV24, write_output(tmp_path / "second.jsonl", [newest, *items[1:]]), later)

    assert (result.new, result.versioned, result.unchanged, result.invalid) == (0, 0, 15, 0)
    [row] = rows(ingest, VTV24, "external_id = %s", ("1473668871635646",))
    assert (row["version"], row["engagement"], row["fetched_at"]) == (
        1, {"reactions": 1250, "comments": 86, "shares": 17}, later,
    )
    [other] = rows(ingest, VTV24, "external_id = %s", ("1473639351638598",))
    assert (other["engagement"], other["fetched_at"]) == ({}, later)


def test_an_edited_post_is_the_next_version(ingest, tmp_path):
    items = committed_items("facebook_page-tintucvtv24-20261104")
    run(ingest, VTV24, write_output(tmp_path / "first.jsonl", items))
    # The page edits its 4th post ("CHÍNH THỨC ÁP DỤNG CƠ CẤU GIÁ BÁN LẺ ĐIỆN SINH HOẠT 5 BẬC").
    edited = {**items[3], "text": items[3]["text"] + " TỪ 1/11"}

    result = run(ingest, VTV24, write_output(tmp_path / "second.jsonl", [edited]))

    assert (result.new, result.versioned) == (0, 1)
    got = rows(ingest, VTV24, "external_id = %s", ("1473599561642577",))
    assert [(r["version"], r["text"]) for r in got] == [
        (1, "CHÍNH THỨC ÁP DỤNG CƠ CẤU GIÁ BÁN LẺ ĐIỆN SINH HOẠT 5 BẬC"),
        (2, "CHÍNH THỨC ÁP DỤNG CƠ CẤU GIÁ BÁN LẺ ĐIỆN SINH HOẠT 5 BẬC TỪ 1/11"),
    ]


def test_posts_without_an_id_or_text_become_ingest_errors(ingest, tmp_path):
    items = committed_items("facebook_page-tintucvtv24-20261104")
    no_id = {k: v for k, v in items[0].items() if k != "id"}
    no_text = {**items[1], "text": None}  # as a photo-only post arrives

    result = run(ingest, VTV24, write_output(tmp_path / "out.jsonl", [no_id, no_text, items[2]]))

    assert (result.seen, result.new, result.invalid) == (3, 1, 2)
    reasons = [r[0] for r in ingest.execute("SELECT reason FROM ingest.ingest_errors ORDER BY id")]
    assert len(reasons) == 2
    assert "no post id" in reasons[0]
    assert "1473639351638598" in reasons[1] and "no text" in reasons[1]


# --- community pages (private captures in corpus-local) -------------------------------


def test_community_page_posts_carry_only_the_page_label(ingest, tmp_path):
    local = corpus.require_local()
    path = write_output(
        tmp_path / "sgct1.jsonl", raw_items(local.fixture("facebook_page-sgct1-20261104").path)
    )

    result = run(ingest, "fb.sgct1", path)

    assert (result.new, result.invalid) == (15, 0)
    got = rows(ingest, "fb.sgct1")
    assert {r["author_label"] for r in got} == {"Sài Gòn Của Tôi"}
    oldest = min(got, key=lambda r: r["published_at"])
    assert (oldest["external_id"], oldest["published_at"], oldest["url"]) == (
        "1183733093984442",
        utc("2026-11-03T03:55:17+00:00"),
        "https://www.facebook.com/SGCT1/posts/"
        "pfbid02CrMkVRi6qr5kxpK24eqvBT3NZQJyeemoPnXp9bXzCPdUbGcNidvMgLr6hDZEimUBl",
    )


def test_page_without_a_label_has_no_author_label(ingest, tmp_path):
    local = corpus.require_local()
    path = write_output(
        tmp_path / "atgt.jsonl", raw_items(local.fixture("facebook_page-atgt-vhgt-20261104").path)
    )

    assert run(ingest, "fb.atgt-vhgt", path).new == 15

    assert {r["author_label"] for r in rows(ingest, "fb.atgt-vhgt")} == {None}
    [first] = rows(ingest, "fb.atgt-vhgt", "external_id = %s", ("1632972338875156",))
    assert (first["text"], first["url"]) == (
        "Anh em đi cao tốc Đà Lạt - Liên Khương chú ý quan sát nhé",
        "https://www.facebook.com/atgt.vhgt/posts/"
        "pfbid02Ek1JG96vmLpXSkUeXpKN2pvYeYvE3YuoHukcG3m5DAHP5ebqKi1AxrEYVAdEbWPyl",
    )


def test_posts_in_the_library_shape_since_afe9492_ingest_like_the_older_shape(ingest, tmp_path):
    # facebook-gql-scraper afe9492 dumps its pydantic post models: reactions as one
    # reaction_count, photos and videos under media_posts (each with its media), a type, a
    # feedback_id, and media posts as timeline entries of their own. The ids, texts and
    # times are the recorded VTV24 post's; the new fields follow the library's models.
    [recorded, *_] = committed_items("facebook_page-tintucvtv24-20261104")
    photo = "https://scontent.fsgn2-1.fna.fbcdn.net/v/t39.30808-6/photo.jpg"
    post = {
        **{k: v for k, v in recorded.items() if k not in ("reactions", "attachments")},
        "type": "post",
        "feedback_id": "ZmVlZGJhY2s6cGZiaWQwMg==",
        "reaction_count": 1250,
        "comments_count": 86,
        "share_count": 17,
        "media_posts_count": 1,
        "media_posts": [{"type": "media_post", "id": "1473668861635647",
                         "media": {"type": "photo", "id": "1473668861635647", "image_url": photo}}],
        "attachments": [{"type": "genericMediaExtLink", "id": "1", "web_link": "https://vtv.vn/a.htm"}],
    }
    media_post = {"type": "media_post", "id": "1473668861635999", "text": "Ảnh: hiện trường vụ cháy",
                  "creation_time": recorded["creation_time"],
                  "media": {"type": "video", "id": "9", "thumbnail_image_url": photo}}

    result = run(ingest, VTV24, write_output(tmp_path / "new.jsonl", [post, media_post]))

    assert (result.new, result.invalid) == (2, 0)
    [row] = rows(ingest, VTV24, "external_id = %s", (recorded["id"],))
    assert row["engagement"] == {"reactions": 1250, "comments": 86, "shares": 17}
    assert row["media_urls"] == [photo]
    assert row["text"] == " ".join(recorded["text"].split())
    [video] = rows(ingest, VTV24, "external_id = %s", ("1473668861635999",))
    assert (video["text"], video["media_urls"]) == ("Ảnh: hiện trường vụ cháy", [photo])


def test_a_post_offers_its_comments_and_shared_articles_and_the_offers_follow_its_count(ingest, tmp_path):
    # docs/specs/context-requests.md: a post with comments offers them (the count as the
    # hint), a shared outside link offers its article; a post with neither offers nothing.
    [recorded, plain, *_] = committed_items("facebook_page-tintucvtv24-20261104")
    post = {
        **{k: v for k, v in recorded.items() if k not in ("reactions", "attachments")},
        "comments_count": 2,
        "attachments": [
            {"type": "genericMediaExtLink", "id": "1",
             "web_link": "https://l.facebook.com/l.php?u=https%3A%2F%2Fvtv.vn%2Fa.htm%3Ffbclid%3Dx"},
            {"type": "genericMediaExtLink", "id": "2", "web_link": "https://www.facebook.com/tintucvtv24/videos/1"},
            {"type": "genericMediaExtLink", "id": "3", "web_link": "https://www.threads.net/@tintucvtv24/post/DdZ7sQvkTFn"},
        ],
    }
    run(ingest, VTV24, write_output(tmp_path / "a.jsonl", [post, plain]))

    def offers(external_id):
        return ingest.execute(
            "SELECT context_offers FROM ingest.raw_items WHERE source_id = %s AND external_id = %s",
            (VTV24, external_id),
        ).fetchone()[0]

    url = rows(ingest, VTV24, "external_id = %s", (recorded["id"],))[0]["url"]
    assert offers(recorded["id"]) == [
        {"target": {"post": {"platform": "facebook_page", "external_id": recorded["id"], "url": url}},
         "produces": "comments", "hint": {"comments": 2}},
        {"target": {"url": "https://vtv.vn/a.htm"}, "produces": "article"},
        {"target": {"url": "https://www.facebook.com/tintucvtv24/videos/1"}, "produces": "post"},
        # An outlet's own Threads post, linked from Facebook: a post the threads resolver reads.
        {"target": {"url": "https://www.threads.com/@tintucvtv24/post/DdZ7sQvkTFn"}, "produces": "post"},
    ]
    assert offers(plain["id"]) == []

    # The next fetch: 40 comments now.
    later = datetime(2026, 11, 4, 8, 27, 20, tzinfo=timezone.utc)
    run(ingest, VTV24, write_output(tmp_path / "b.jsonl", [{**post, "comments_count": 40}]), later)
    assert offers(recorded["id"])[0]["hint"] == {"comments": 40}
