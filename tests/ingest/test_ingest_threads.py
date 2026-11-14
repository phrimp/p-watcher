"""Seam 1 (ingestion spec, Testing Decisions) for the threads_user platform: scraper output
for a Threads profile → inbox rows, ingest errors and context offers, in a migrated database.

The raw items are built the way the scraper builds them: upstream's recorded profile tab
(corpus/threads/upstream-190edf73f5, @zuck) read by the vendored parsers, each thread through
``threads_post.raw_item``. Expected values were copied by hand from the fixture. The sources are
built here, so config/sources.yaml needs no Threads entry.
"""

from __future__ import annotations

import copy
import json
from datetime import datetime, timezone
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest import scraper_output
from observe.ingest.platforms import threads_post
from observe.ingest.registry import Source
from observe.ingest.runner import ingest_output
from observe.ingest.vendor.threads_scraper.threads import parsers

FETCHED_AT = datetime(2026, 9, 21, 9, 0, tzinfo=timezone.utc)
ZUCK = Source(id="threads.zuck", platform="threads_user", ref="zuck", interval_minutes=15,
              hot_interval_minutes=None, enabled=True, trust="outlet", label="Mark Zuckerberg")

ROW_COLUMNS = (
    "schema_version, source_id, item_kind, external_id, parent_external_id, url, title,"
    " text, published_at, published_at_estimated, author_label, engagement, media_urls,"
    " fetched_at, version"
)


def fixture(name: str) -> dict:
    return json.loads(corpus.committed().fixture(f"threads-upstream-{name}").path.read_text("utf-8"))


def tab_threads() -> list[dict]:
    """The profile tab's 6 threads as the vendored parser reads them, newest first."""
    return parsers.threads_list(fixture("tab_posts")["mediaData"]["edges"])


def items(threads: list[dict], platform: str = "threads_user") -> list[dict]:
    return [threads_post.raw_item(t, platform) for t in threads]


@pytest.fixture
def ingest(admin_conn, role_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute(
        "TRUNCATE ingest.context_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.fetch_runs RESTART IDENTITY CASCADE"
    )


def run(conn, raw: list, tmp_path: Path, source: Source = ZUCK, fetched_at: datetime = FETCHED_AT, name="out"):
    path = tmp_path / f"{name}.jsonl"
    scraper_output.write(path, raw)
    return ingest_output(conn, source, path, fetched_at=fetched_at)


def rows(conn, source_id: str = ZUCK.id, where: str = "TRUE", params: tuple = ()):
    cur = conn.execute(
        f"SELECT {ROW_COLUMNS} FROM ingest.raw_items WHERE source_id = %s AND {where} ORDER BY id, version",
        (source_id, *params),
    )
    names = [c.name for c in cur.description]
    return [dict(zip(names, r)) for r in cur.fetchall()]


def utc(text: str) -> datetime:
    return datetime.fromisoformat(text)


# ---- the profile tab --------------------------------------------------------------------

def test_a_profile_tab_becomes_one_inbox_row_per_thread(ingest, tmp_path):
    result = run(ingest, items(tab_threads()), tmp_path)

    assert (result.seen, result.new, result.versioned, result.unchanged, result.invalid) == (6, 6, 0, 0, 0)
    got = rows(ingest)
    assert [r["external_id"] for r in got] == [
        "3988481471392330087", "3987048990160038468", "3981852126213720917",
        "3977518562965884838", "3976727027311504081", "3976058885715452091",
    ]
    first = got[0]
    assert {k: v for k, v in first.items() if k != "text"} == {
        "schema_version": 1,
        "source_id": ZUCK.id,
        "item_kind": "post",
        "external_id": "3988481471392330087",
        "parent_external_id": None,
        "url": "https://www.threads.com/@zuck/post/DdZ7sQvkTFn",
        "title": None,
        "published_at": utc("2026-09-17T22:27:44+00:00"),
        "published_at_estimated": False,
        "author_label": "Mark Zuckerberg",
        "engagement": {"reactions": 1728, "comments": 278, "shares": 133 + 29 + 87},
        "media_urls": [],
        "fetched_at": FETCHED_AT,
        "version": 1,
    }
    assert first["text"].startswith("Muse for Mac is out today!")


def test_a_self_thread_is_one_item_with_its_posts_text_in_order(ingest, tmp_path):
    run(ingest, items(tab_threads()), tmp_path)

    [chain] = rows(ingest, where="external_id = %s", params=("3987048990160038468",))
    text = chain["text"]
    assert chain["url"] == "https://www.threads.com/@zuck/post/DdU1-6okapE"
    # The root, then the three continuations, in order, whitespace collapsed.
    assert text.startswith("Last month I wrote about how we can build a positive and saf")
    order = [text.find(part) for part in (
        "its own actions to ensure that happens.",
        "The reality is: - People won't want to use agents that are",
        "- Labs face significant liability if their models cause harm",
        "- Engaging independent evaluators and advisors is industry b",
    )]
    assert -1 not in order and order == sorted(order)
    assert text.endswith("nd more diverse ecosystem of evaluators.")
    assert "\n" not in text


def test_image_and_video_posts_keep_their_media_urls(ingest, tmp_path):
    run(ingest, items(tab_threads()), tmp_path)

    [image] = rows(ingest, where="external_id = %s", params=("3977518562965884838",))
    [video] = rows(ingest, where="external_id = %s", params=("3976727027311504081",))
    assert len(image["media_urls"]) == 1 and image["media_urls"][0].startswith("https://instagram.fdel3-5.fna.fbcdn.net/")
    # A video: its cover image and the video itself.
    assert len(video["media_urls"]) == 2
    assert all(u.startswith("https://instagram.") for u in video["media_urls"])


def test_fetching_again_with_new_counts_updates_engagement_in_place(ingest, tmp_path):
    threads = tab_threads()
    run(ingest, items(threads), tmp_path, name="a")
    later = copy.deepcopy(threads)
    later[0]["posts"][0]["stats"]["like_count"] = 2000
    later[0]["posts"][0]["stats"]["reply_count"] = 300

    result = run(ingest, items(later), tmp_path, fetched_at=datetime(2026, 9, 21, 10, 0, tzinfo=timezone.utc), name="b")

    assert (result.new, result.versioned, result.unchanged) == (0, 0, 6)
    [row] = rows(ingest, where="external_id = %s", params=("3988481471392330087",))
    assert row["version"] == 1 and row["engagement"]["reactions"] == 2000 and row["engagement"]["comments"] == 300


def test_an_edited_post_is_the_next_version(ingest, tmp_path):
    threads = tab_threads()
    run(ingest, items(threads), tmp_path, name="a")
    edited = copy.deepcopy(threads)
    edited[0]["posts"][0]["text"] = "Muse for Mac is out today! (edited)"
    edited[0]["posts"][0]["is_edited"] = True

    result = run(ingest, items(edited[:1]), tmp_path, name="b")

    assert result.versioned == 1
    versions = rows(ingest, where="external_id = %s", params=("3988481471392330087",))
    assert [v["version"] for v in versions] == [1, 2] and versions[1]["text"] == "Muse for Mac is out today! (edited)"


def test_vietnamese_text_keeps_its_diacritics(ingest, tmp_path):
    [thread] = copy.deepcopy(tab_threads()[:1])
    thread["posts"][0]["text"] = "Kẹt xe nghiêm trọng ở cầu Sài Gòn, hướng về Thủ Đức."
    run(ingest, items([thread]), tmp_path)
    [row] = rows(ingest)
    assert row["text"] == "Kẹt xe nghiêm trọng ở cầu Sài Gòn, hướng về Thủ Đức."


# ---- what isn't stored as written -------------------------------------------------------

def test_a_post_with_no_text_is_nothing_to_read(ingest, tmp_path):
    [thread] = copy.deepcopy(tab_threads()[3:4])  # the image post
    thread["posts"][0]["text"] = None
    result = run(ingest, items([thread]), tmp_path)
    assert (result.new, result.invalid, result.nothing_to_read) == (0, 1, 1)
    assert not result.all_invalid


def test_an_unavailable_post_is_skipped_with_its_reason(ingest, tmp_path):
    [thread] = copy.deepcopy(tab_threads()[:1])
    thread["posts"][0]["is_unavailable"] = True
    thread["posts"][0]["unavailable_reason"] = "deleted"
    result = run(ingest, items([thread]), tmp_path)
    assert (result.new, result.invalid, result.nothing_to_read) == (0, 1, 1)
    [error] = ingest.execute("SELECT reason FROM ingest.ingest_errors").fetchall()
    assert "unavailable" in error[0] and "deleted" in error[0]


@pytest.mark.parametrize("bad", [
    {"posts": []},
    {"id": "1", "posts": []},
    {"id": "1", "posts": [{"id": "1", "text": 5}]},
    {"id": "1", "posts": [{"id": "1", "text": "x", "published_at": "yesterday"}]},
    "not an object",
], ids=["no id", "no posts", "text not a string", "time not ISO", "not an object"])
def test_unreadable_raw_items_become_ingest_errors(ingest, tmp_path, bad):
    good = items(tab_threads()[:1])
    result = run(ingest, [bad, *good], tmp_path)
    assert (result.new, result.invalid) == (1, 1)
    assert ingest.execute("SELECT count(*) FROM ingest.ingest_errors").fetchone()[0] == 1


# ---- reposts, other authors and the label -------------------------------------------------

def test_a_repost_reads_as_the_reposted_text_without_the_source_label(ingest, tmp_path):
    repost = parsers.post(fixture("post_repost")["media"])
    thread = {"id": repost["id"], "posts": [repost], "parent_post_unavailable_reason": None}
    run(ingest, items([thread]), tmp_path)
    [row] = rows(ingest)
    assert row["external_id"] == "3947518525070147667"
    assert row["url"] == "https://www.threads.com/@zuck/post/DbIZy8HFIBT"
    assert row["text"].startswith("We believe the future will have fewer barriers and more brea")
    # The words are @meta's, not the source's.
    assert row["author_label"] is None


def test_a_quote_reads_as_the_posts_own_text_and_keeps_the_quoted_post_in_the_payload(ingest, tmp_path):
    [thread] = copy.deepcopy(tab_threads()[:1])
    thread["posts"][0]["quoted_post"] = {
        "id": "3947513500025400936", "code": "DbIYp0LEq5o", "link": "https://www.threads.com/@meta/post/DbIYp0LEq5o",
        "text": "Words of the quoted post", "published_at": "2026-07-23T09:51:00Z",
        "author": {"id": "1", "username": "meta"},
    }
    run(ingest, items([thread]), tmp_path)
    [row] = rows(ingest)
    assert row["text"].startswith("Muse for Mac is out today!") and "Words of the quoted post" not in row["text"]
    assert row["author_label"] == "Mark Zuckerberg"
    [payload] = ingest.execute("SELECT payload FROM ingest.raw_items").fetchone()
    assert payload["posts"][0]["quoted_post"] == {
        "id": "3947513500025400936", "code": "DbIYp0LEq5o", "link": "https://www.threads.com/t/DbIYp0LEq5o",
        "text": "Words of the quoted post", "published_at": "2026-07-23T09:51:00Z",
    }


def test_raw_item_keeps_only_the_authors_own_continuations():
    [thread] = copy.deepcopy(tab_threads()[1:2])
    thread["posts"][2]["author"] = {"id": "1", "username": "someone.else", "full_name": "Someone Else",
                                    "link": "https://www.threads.com/@someone.else", "profile_picture": None,
                                    "is_verified": False, "is_private": False}
    raw = threads_post.raw_item(thread, "threads_user")
    assert [p["id"] for p in raw["posts"]] == ["3987048990160038468", "3987048991619661313", "3987048990545891063"]
    assert raw["posts"][0]["author"] == {"id": "63055343223", "username": "zuck"}


def test_raw_item_for_a_search_or_feed_platform_keeps_no_author_anywhere():
    [thread] = tab_threads()[:1]
    raw = threads_post.raw_item(thread, "threads_search")
    text = json.dumps(raw)
    assert "zuck" not in text and "author" not in text
    assert raw["posts"][0]["link"] == "https://www.threads.com/t/DdZ7sQvkTFn"


def test_raw_item_drops_people_and_extras_the_inbox_does_not_need():
    [thread] = tab_threads()[1:2]
    post = threads_post.raw_item(thread, "threads_user")["posts"][0]
    for gone in ("mentions", "replied_to_user", "thread_author", "stickers", "music", "gif"):
        assert gone not in post
    assert post["links"] == ["http://meta.com/thefutureisforeveryone"]


# ---- context offers -----------------------------------------------------------------------

def test_a_thread_offers_its_replies_and_its_links(ingest, tmp_path):
    [first, *_] = copy.deepcopy(tab_threads())
    first["posts"][0]["links"].append({"link": "https://www.threads.net/@vnexpress.net/post/DdZ7sQvkTFn?xmt=a",
                                       "display_text": "threads.net/…"})
    # A profile isn't a post: nothing reads it (the article resolver skips Threads pages).
    first["posts"][0]["links"].append({"link": "https://www.threads.com/@vnexpress.net", "display_text": "@vnexpress.net"})
    first["posts"][0]["link_preview"] = {"link": "https://l.threads.com/?u=https%3A%2F%2Fvnexpress.net%2Fa-5140178.html",
                                         "title": "TP HCM", "domain": "vnexpress.net"}
    run(ingest, items([first]), tmp_path)

    [offers] = ingest.execute("SELECT context_offers FROM ingest.raw_items").fetchone()
    assert offers == [
        {"target": {"post": {"platform": "threads_user", "external_id": "3988481471392330087",
                             "url": "https://www.threads.com/@zuck/post/DdZ7sQvkTFn"}},
         "produces": "comments", "hint": {"comments": 278}},
        {"target": {"url": "http://ai.meta.com/muse/download"}, "produces": "article"},
        {"target": {"url": "https://www.threads.com/@vnexpress.net/post/DdZ7sQvkTFn"}, "produces": "post"},
        {"target": {"url": "https://www.threads.com/@vnexpress.net"}, "produces": "article"},
        {"target": {"url": "https://vnexpress.net/a-5140178.html"}, "produces": "article"},
    ]


def test_a_thread_with_no_replies_and_no_links_offers_nothing(ingest, tmp_path):
    [thread] = copy.deepcopy(tab_threads()[2:3])
    thread["posts"][0]["stats"]["reply_count"] = 0
    run(ingest, items([thread]), tmp_path)
    [offers] = ingest.execute("SELECT context_offers FROM ingest.raw_items").fetchone()
    assert offers == []


# ---- discovery platforms (docs/specs/threads.md) -------------------------------------------

SEARCH = Source(id="threads.search.city", platform="threads_search", ref=("recent:muse", "tag:saigon"),
                interval_minutes=30, hot_interval_minutes=None, enabled=True, trust="unknown")


def test_a_discovered_thread_is_stored_with_no_author_anywhere(ingest, tmp_path):
    [thread] = copy.deepcopy(tab_threads()[:1])
    thread["posts"][0]["topic"] = {"id": "11", "name": "Saigon", "link": "https://www.threads.com/tag/Saigon",
                                   "is_community": False, "emoji": None}
    raw = threads_post.raw_item(thread, "threads_search", found_by={"query": "tag:saigon", "why": "trending"})
    run(ingest, [raw], tmp_path, source=SEARCH)

    [row] = rows(ingest, SEARCH.id)
    assert row["url"] == "https://www.threads.com/t/DdZ7sQvkTFn"
    assert row["author_label"] is None
    [payload] = ingest.execute("SELECT payload FROM ingest.raw_items").fetchone()
    assert "zuck" not in json.dumps(row, default=str) + json.dumps(payload)
    assert payload["found_by"] == {"query": "tag:saigon", "why": "trending"}
    assert payload["posts"][0]["topic"] == {"id": "11", "name": "Saigon"}


def test_a_thread_two_queries_found_across_runs_is_one_row_with_its_counts_updated(ingest, tmp_path):
    threads = tab_threads()[:2]
    first = [threads_post.raw_item(t, "threads_search", found_by={"query": "recent:muse"}) for t in threads]
    run(ingest, first, tmp_path, source=SEARCH, name="a")
    later = copy.deepcopy(threads)
    later[0]["posts"][0]["stats"]["like_count"] = 9999
    again = [threads_post.raw_item(t, "threads_search", found_by={"query": "tag:saigon"}) for t in later]

    result = run(ingest, again, tmp_path, source=SEARCH, name="b",
                 fetched_at=datetime(2026, 9, 21, 10, 0, tzinfo=timezone.utc))

    assert (result.new, result.versioned, result.unchanged) == (0, 0, 2)
    got = rows(ingest, SEARCH.id)
    assert len(got) == 2 and got[0]["engagement"]["reactions"] == 9999
