"""The article resolver (docs/specs/context-requests.md, slice C.2): main text extraction
on the recorded pages of each outlet (corpus articles/), every expected value copied by
hand from the pages; and resolve mode against a local stand-in web server."""

from __future__ import annotations

import http.server
import json
import threading
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest.resolvers import article

PAGES = {
    "article-vnexpress-5141210": (
        "Mỗi ngày TP HCM cần thu hơn 3.900 tỷ đồng",
        "Thành phố phải thu hơn 238.000 tỷ đồng trong hai tháng cuối năm",
        None,
    ),
    "article-tuoitre-100261105213801344": (
        "Gỡ từng nút thắt, mặt bằng dự án quốc lộ 22 TP.HCM dần liền mạch",
        "Đầu tháng 11-2026, dọc quốc lộ 22 (nay là đường Lê Quang Đạo), đoạn qua các xã Bà Điểm, Hóc Môn",
        "2026-11-06T10:26:00+07:00",
    ),
    "article-thanhnien-185261106072116257": (
        "Xe tải chạy trên vỉa hè ở TP.HCM, Cục trưởng Cục CSGT chỉ đạo xử lý",
        "Ngày 6.11, theo thông tin từ Cục CSGT (C08, Bộ Công an), Đội CSGT Phú Lâm",
        "2026-11-06T08:21:00+07:00",
    ),
    "article-nld-196260626010207289": (
        "Xe buýt 2 tầng màu hồng sắp lăn bánh ở TP HCM - Báo Người Lao Động",
        "Từ ngày 4-7, TPHCM sẽ chính thức đưa vào khai thác tuyến xe buýt du lịch 2 tầng",
        "2026-06-29T12:54:00+07:00",
    ),
    "article-sggp-post880242": (
        "Bắt 2 đối tượng trong vụ đâm chết người sau mâu thuẫn ăn nhậu",
        "Ngày 5-11, Công an TPHCM cho biết, Phòng Cảnh sát hình sự phối hợp Công an xã Nhà Bè",
        "2026-11-05T18:57:39+07:00",
    ),
}


def page(fixture_id: str) -> str:
    return corpus.committed().fixture(fixture_id).path.read_text(encoding="utf-8")


@pytest.mark.parametrize("fixture_id", sorted(PAGES))
def test_each_outlets_article_body_title_and_time(fixture_id):
    title, starts, published = PAGES[fixture_id]
    got_title, text, got_published = article.extract(page(fixture_id))
    assert got_title == title
    assert text.startswith(starts)
    assert article._published(got_published) == published
    # The body only: no menus, scripts or captions, and no byline at the end.
    assert len(text) > 800
    for junk in ("function(", "Đăng nhập", "Bình luận", "Quảng cáo"):
        assert junk not in text, junk


def test_vnexpress_loses_the_journalists_byline():
    _, text, _ = article.extract(page("article-vnexpress-5141210"))
    assert not text.endswith("Lê Tuyết")


class _Site(http.server.BaseHTTPRequestHandler):
    pages: dict[str, tuple[int, str, bytes]] = {}

    def do_GET(self):  # noqa: N802 (http.server's name)
        status, kind, body = self.pages.get(self.path, (404, "text/html", b"not found"))
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):  # quiet
        pass


@pytest.fixture
def site():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()


def test_extraction_survives_unclosed_paragraphs_and_takes_the_first_visible_title():
    html = ("<html><header><h1>Logo</h1></header><body><h1>Tiêu đề thật</h1><article>"
            "<p>" + "Đoạn một rất dài về vụ việc tại đường Lê Lợi, phường Bến Thành. " * 3
            + "<p>" + "Đoạn hai kể tiếp diễn biến của vụ việc trong buổi chiều cùng ngày. " * 3
            + "<p>Theo TTXVN.</article></body></html>")
    title, text, _ = article.extract(html)
    assert title == "Tiêu đề thật"
    paragraphs = text.split("\n")
    assert len(paragraphs) == 2 and paragraphs[1].startswith("Đoạn hai")


def test_resolve_mode_refuses_private_addresses(tmp_path, monkeypatch):
    monkeypatch.setattr(article, "ALLOW_PRIVATE_ADDRESSES", False)
    targets = [{"target": {"url": "http://127.0.0.1:9/admin"}, "produces": "article"},
               {"target": {"url": "http://[::1"}, "produces": "article"}]
    requests = tmp_path / "requests.jsonl"
    requests.write_text(json.dumps({"request": 1, "source_id": "s", "external_id": "x", "url": "u",
                                    "targets": targets}) + "\n")
    out = tmp_path / "out.jsonl"
    assert article.main(["--resolve", str(requests), "--output", str(out)]) == 0
    [answer] = [json.loads(line) for line in out.read_text().splitlines()]
    assert [t["result"] for t in answer["targets"]] == ["unsupported", "unsupported"]


def test_resolve_mode_answers_each_target(site, tmp_path, monkeypatch):
    monkeypatch.setattr(article, "ALLOW_PRIVATE_ADDRESSES", True)  # the stand-in site is local
    _Site.pages = {
        "/tt.htm": (200, "text/html; charset=utf-8", page("article-thanhnien-185261106072116257").encode()),
        "/empty.htm": (200, "text/html", "<html><body><p>Trang chủ</p></body></html>".encode()),
        "/photo.jpg": (200, "image/jpeg", b"\xff\xd8"),
        "/busy": (503, "text/html", b"busy"),
    }
    targets = [{"target": {"url": f"{site}{path}"}, "produces": "article"}
               for path in ("/tt.htm", "/gone.htm", "/empty.htm", "/photo.jpg", "/busy")]
    requests = tmp_path / "requests.jsonl"
    requests.write_text(json.dumps({"request": 7, "source_id": "rss.thanhnien.thoi-su", "external_id": "x",
                                    "url": "https://thanhnien.vn/x.htm", "targets": targets}) + "\n")
    out = tmp_path / "out.jsonl"

    assert article.main(["--resolve", str(requests), "--output", str(out)]) == 0

    lines = [json.loads(line) for line in out.read_text(encoding="utf-8").splitlines()]
    [item_line, answer] = lines
    assert item_line["request"] == 7
    assert item_line["item"]["kind"] == "article"
    assert item_line["item"]["text"].startswith("Ngày 6.11, theo thông tin từ Cục CSGT")
    assert item_line["item"]["published_at"] == "2026-11-06T08:21:00+07:00"
    assert [t["result"] for t in answer["targets"]] == ["found", "gone", "none", "unsupported", "failed"]


def test_an_address_that_doesnt_read_is_not_public_and_fails_only_its_target(monkeypatch):
    # Whatever getaddrinfo gives back, a target's trouble stays that target's result.
    monkeypatch.setattr(article, "ALLOW_PRIVATE_ADDRESSES", False)
    monkeypatch.setattr(article.socket, "getaddrinfo", lambda host, port: [(None, None, None, "", ("bogus%", 0))])
    import httpx

    with httpx.Client(event_hooks={"request": [article._check_host]}) as client:
        result, reason, item = article.resolve_target(client, "https://example.vn/a.htm")
    assert (result, item) == ("unsupported", None)
    assert "not a public address" in reason


def test_a_content_length_that_doesnt_read_is_not_trusted():
    assert article._declared_length("123, 123") is None
    assert article._declared_length("") is None
    assert article._declared_length("456") == 456


def test_the_article_resolver_leaves_threads_pages_alone():
    # Logged out, a Threads page is a login wall, not an article (the Threads platform reads
    # posts itself): the catalog row the pipeline matches hosts against excludes them.
    from observe.ingest.resolvers import RESOLVERS

    [accept] = RESOLVERS["article"].catalog_row(enabled=True)["accepts"]
    assert {"threads.com", "*.threads.com", "threads.net", "*.threads.net"} <= set(accept["url"]["except"])
