"""The facebook resolver (docs/specs/context-requests.md, slice C.3) at its library seam:
a stand-in for facebook-gql-scraper with the shapes the live check of 2026-11-12 showed
(post by id or pfbid, comments with id, text, creation_time, reaction_count), so no test
reaches Facebook."""

from __future__ import annotations

import io
import json
import types

import pytest

from observe.ingest.resolvers import facebook
from observe.ingest.scrapers.facebook_page import EXIT_RATE_LIMITED, BudgetSpent, RateLimited


class FakeLibrary:
    """facebook_gql_scraper's surface the resolver uses."""

    class FacebookGqlScraperException(Exception):
        pass

    class FacebookNotFoundError(FacebookGqlScraperException):
        pass

    class SessionExpiredError(FacebookGqlScraperException):
        pass

    class FacebookAccessException(FacebookGqlScraperException):
        pass

    class InvalidIdTypeError(FacebookGqlScraperException, ValueError):
        pass

    def __init__(self, posts: dict[str, dict], fail: dict[str, Exception] | None = None):
        lib = self
        self.calls: list[tuple[str, str]] = []

        class Post:
            def __init__(self, data):
                self.__dict__.update(data)

            def get_comments(self):
                # The library's Comment keeps its model's data in _data (afe9492).
                return iter(types.SimpleNamespace(_data=c) for c in self.comments)

            @classmethod
            def from_post_id(cls, ctx, post_id):
                return cls._get(("id", post_id))

            @classmethod
            def from_pfbid(cls, ctx, pfbid):
                return cls._get(("pfbid", pfbid))

            @classmethod
            def _get(cls, key):
                lib.calls.append(key)
                if key[1] in (fail or {}):
                    raise (fail or {})[key[1]]
                if key[1] not in posts:
                    raise lib.FacebookNotFoundError(f"no post {key[1]}")
                return cls(posts[key[1]])

        self.Post = Post


def run(lib, targets, counter=None) -> tuple[int, list[dict]]:
    out = io.StringIO()
    counter = counter or types.SimpleNamespace(stopped=None)
    code = facebook.resolve(lib, object(), counter, [{"request": 1, "targets": targets}], out)
    return code, [json.loads(line) for line in out.getvalue().splitlines()]


POST = {"post": {"platform": "facebook_page", "external_id": "1482540164081850",
                 "url": "https://www.facebook.com/1482540164081850"}}


def comment(i: int, text: str, reactions: object = 3) -> dict:
    # The fields of the library's comment model (ParserComment), author included: it must
    # not come through.
    return {"type": "comment", "id": f"c{i}", "text": text, "creation_time": 1794456006 + i,
            "reaction_count": reactions, "reply_count": 0,
            "author": {"id": "100001", "name": "Nguyễn Văn A", "url": "https://www.facebook.com/a"}}


def test_a_posts_comments_become_anonymous_comment_contexts():
    lib = FakeLibrary({"1482540164081850": {"comments": [
        comment(1, "ngay cầu Sài Gòn đó mọi người", 12), comment(2, ""), comment(3, "kẹt cứng luôn", None),
    ]}})
    code, lines = run(lib, [{"target": POST, "produces": "comments", "hint": {"comments": 3}}])
    assert code == 0
    items = [line["item"] for line in lines if "item" in line]
    assert items == [
        {"kind": "comment", "id": "c1", "text": "ngay cầu Sài Gòn đó mọi người",
         "published_at": "2026-11-12T04:00:07+00:00", "reactions": 12},
        {"kind": "comment", "id": "c3", "text": "kẹt cứng luôn", "published_at": "2026-11-12T04:00:09+00:00",
         "reactions": None},
    ]
    assert all("author" not in item for item in items)
    assert "Nguyễn Văn A" not in json.dumps(lines, ensure_ascii=False)
    assert lines[-1] == {"answer": 1, "targets": [{"target": POST, "result": "found", "reason": ""}]}


def test_post_links_are_read_by_pfbid_or_id_and_other_links_are_unsupported():
    lib = FakeLibrary({
        "pfbid02JH79X6tge7vjeQZeCjgwEhLD6d1FCT7Mazoxfn97uCWQf7QpVxKCKexafU27UExfl": {
            "id": "1482540164081850", "url": "https://www.facebook.com/x/posts/1", "title": None,
            "text": "Ùn tắc tại nút giao An Phú", "creation_time": 1794456006},
    })
    links = [
        "https://www.facebook.com/tintucvtv24/posts/pfbid02JH79X6tge7vjeQZeCjgwEhLD6d1FCT7Mazoxfn97uCWQf7QpVxKCKexafU27UExfl",
        "https://www.facebook.com/story.php?story_fbid=999&id=1",
        "https://www.facebook.com/tintucvtv24/videos/1",
    ]
    code, lines = run(lib, [{"target": {"url": u}, "produces": "post"} for u in links])
    assert code == 0
    [item] = [line["item"] for line in lines if "item" in line]
    assert (item["kind"], item["id"], item["text"]) == ("post", "1482540164081850", "Ùn tắc tại nút giao An Phú")
    assert "title" not in item
    assert [t["result"] for t in lines[-1]["targets"]] == ["found", "gone", "unsupported"]
    assert lib.calls == [("pfbid", links[0].rsplit("/", 1)[1]), ("id", "999")]


def test_an_expired_session_or_a_spent_budget_stops_the_run_without_an_answer():
    lib = FakeLibrary({}, fail={"1482540164081850": FakeLibrary.SessionExpiredError("checkpoint")})
    code, lines = run(lib, [{"target": POST, "produces": "comments"}])
    assert code == 2 and [list(line) for line in lines] == [["defer", "reason"]]

    # A spent budget after one target's comments: the request's items aren't written, it waits.
    lib = FakeLibrary({"1482540164081850": {"comments": [comment(1, "ở cầu Sài Gòn")]}},
                      fail={"999": BudgetSpent("20 requests used")})
    second = {"post": {"platform": "facebook_page", "external_id": "999", "url": "u"}}
    code, lines = run(lib, [{"target": POST, "produces": "comments"}, {"target": second, "produces": "comments"}])
    assert code == 0 and lines == [{"defer": 1, "reason": "request budget spent: 20 requests used"}]


def test_a_stop_the_library_swallows_while_paging_comments_defers_the_request():
    # Facebook limits the account after the first page of comments; the library catches
    # the stop and just ends the comments. The partial answer must not settle the request.
    counter = types.SimpleNamespace(stopped=None)
    lib = FakeLibrary({"1482540164081850": {"comments": [comment(1, "ở cầu Sài Gòn"), comment(2, "kẹt xe")]}})

    def get_comments(post):
        yield types.SimpleNamespace(_data=post.comments[0])
        counter.stopped = RateLimited("HTTP 429")

    lib.Post.get_comments = get_comments
    code, lines = run(lib, [{"target": POST, "produces": "comments"}], counter)
    assert code == EXIT_RATE_LIMITED
    assert lines == [{"defer": 1, "reason": "rate limited or blocked: HTTP 429"}]


@pytest.mark.parametrize("url, key", [
    ("https://www.facebook.com/groups/123/posts/456/", ("id", "456")),
    ("https://www.facebook.com/permalink.php?story_fbid=pfbid0abc&id=1", ("pfbid", "pfbid0abc")),
    ("https://www.facebook.com/reel/1432786245114189/", None),
])
def test_post_keys(url, key):
    assert facebook.post_key(url) == key
