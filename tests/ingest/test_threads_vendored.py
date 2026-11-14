"""The vendored Threads scraper (observe/ingest/vendor/threads_scraper, VENDORED.md).

Two things are pinned here:
- the upstream parsers' field mapping, on upstream's recorded payloads of public accounts
  (corpus/threads/upstream-190edf73f5), so a re-vendor that changes the mapping fails loudly;
  ported from upstream's threads/test_parsers.py at 190edf73f5 (the assertions on fixtures of
  private people and on the HTTP server's schemas are left out);
- our patches: one attempt and no sleep on a block, the request hook before every send, no
  swallowed errors, no proxy from the environment, a tag search in one request.

No test talks to threads.com: the transport tests replace the curl session.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

import pytest

from observe import corpus
from observe.ingest.vendor.threads_scraper import config
from observe.ingest.vendor.threads_scraper.threads import discovery, fetch, queries, refs, ssr
from observe.ingest.vendor.threads_scraper.threads import parsers as P

VENDOR = Path(fetch.__file__).resolve().parents[1]


def load(name: str) -> dict:
    fixture = corpus.committed().fixture(f"threads-upstream-{name}")
    return json.loads(fixture.path.read_text(encoding="utf-8"))


# ---- the vendored files ---------------------------------------------------------------

# sha256 of the files copied unchanged from omkarcloud/threads-scraper@190edf73f5 (VENDORED.md).
VERBATIM = {
    "LICENSE": "7caaf660b4e720b0427dfbbc41263209de86687feb0fa9eb7bda7b32fde17611",
    "scraper_errors.py": "47b0040de79b3e51f73730f715029daddd4f4b3c7f368a6b532768467720ede5",
    "threads/__init__.py": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    "threads/parsers.py": "2c08d6b05e89add91e0d9ae58ac19db83a5b8fc95f2bfb7e3ccf76d9bdb249b6",
    "threads/posts.py": "574513375719ddca36a215bbf466c01988c5f174a2830d4236721b494b2ac4a2",
    "threads/queries.py": "cd7fd73b702561ad60d9e14958bab99045c8fe7d63c51f39bd3c9a3317c9bf9d",
    "threads/refs.py": "d141c47ad5f37bdc082ab191e4e7dca130785b68f8dac215225a2e496cf60fae",
    "threads/users.py": "40f4e27344064c0fcacc364009c674f4f98397ff118a3ce2314e1983599e2ee6",
}


@pytest.mark.parametrize("name", sorted(VERBATIM))
def test_unpatched_files_are_byte_identical_to_upstream(name):
    digest = hashlib.sha256((VENDOR / name).read_bytes()).hexdigest()
    assert digest == VERBATIM[name], f"{name} differs from upstream: record the patch in VENDORED.md"


def test_every_vendored_file_is_listed_in_vendored_md():
    listed = (VENDOR / "VENDORED.md").read_text(encoding="utf-8")
    for path in sorted(VENDOR.rglob("*")):
        if path.is_file() and "__pycache__" not in path.parts and path.name != "VENDORED.md":
            name = path.relative_to(VENDOR).as_posix()
            assert f"`{name}`" in listed, f"{name} is not described in VENDORED.md"


# ---- refs (ported) --------------------------------------------------------------------

def test_code_and_id_round_trip():
    assert refs.code_to_id("DdZ7sQvkTFn") == "3988481471392330087"
    assert refs.id_to_code("3988481471392330087") == "DdZ7sQvkTFn"
    assert refs.code_to_id("Db2gd-oFEiA") == "3960495719916521600"


@pytest.mark.parametrize("value", [
    "zuck", "@zuck", "@Zuck", " ZUCK ",
    "https://www.threads.com/@zuck", "https://www.threads.net/@zuck/",
    "threads.com/@zuck", "https://www.threads.com/@zuck/post/DdZ7sQvkTFn",
])
def test_user_ref_username_forms(value):
    assert refs.resolve_user(value) == {"id": None, "username": "zuck"}


def test_user_ref_id_and_forced_username():
    assert refs.resolve_user("63055343223") == {"id": "63055343223", "username": None}
    assert refs.resolve_user("@123") == {"id": None, "username": "123"}


@pytest.mark.parametrize("value", ["", "not a user!", "https://instagram.com/zuck",
                                   "https://www.threads.com/search?q=x", "a" * 31])
def test_user_ref_rejects(value):
    with pytest.raises(ValueError):
        refs.resolve_user(value)


@pytest.mark.parametrize("value", [
    "DdZ7sQvkTFn", "3988481471392330087", "3988481471392330087_63055343223",
    "https://www.threads.com/@zuck/post/DdZ7sQvkTFn", "https://www.threads.net/@zuck/post/DdZ7sQvkTFn/media",
    "https://www.threads.com/t/DdZ7sQvkTFn", "www.threads.com/@zuck/post/DdZ7sQvkTFn?xmt=abc",
])
def test_post_ref_forms(value):
    assert refs.resolve_post(value) == "3988481471392330087"


@pytest.mark.parametrize("value", ["", "https://example.com/t/DdZ7sQvkTFn", "https://www.threads.com/@zuck",
                                   "no spaces allowed"])
def test_post_ref_rejects(value):
    with pytest.raises(ValueError):
        refs.resolve_post(value)


def test_tag_ref_and_link_forms():
    assert refs.resolve_tag("#python") == {"name": "python", "id": None}
    assert refs.resolve_tag("https://www.threads.com/tag/python") == {"name": "python", "id": None}
    assert refs.resolve_tag("https://www.threads.com/search?q=AI%20Threads&serp_type=tags&tag_id=18399895213044171") == \
        {"name": "AI Threads", "id": "18399895213044171"}
    with pytest.raises(ValueError):
        refs.resolve_tag("#")
    assert refs.tag_link("python") == "https://www.threads.com/tag/python"
    assert refs.tag_link("AI Threads", "18399895213044171") == \
        "https://www.threads.com/search?q=AI+Threads&serp_type=tags&tag_id=18399895213044171"


# ---- queries and ssr (ported) -----------------------------------------------------------

def test_variables_carry_every_declared_provider():
    for name, query in queries.QUERIES.items():
        variables = queries.variables_for(name, x=1)
        assert variables["x"] == 1
        for provider in query["providers"]:
            assert isinstance(variables[f"__relay_internal__pv__{provider}relayprovider"], bool), (name, provider)
    assert queries.PROVIDER_VALUES["BarcelonaIsLoggedOut"] is True
    assert queries.PROVIDER_VALUES["BarcelonaIsLoggedIn"] is False


def _page(entries, attrs='type="application/json" data-content-len="10" data-sjs', extra=""):
    blob = {"require": [["ScheduledServerJS", "handle", None, [{"__bbox": {"require": [
        ["RelayPrefetchedStreamCache", "next", [], [key, {"__bbox": {"complete": True, "result": {"data": data}}}]]
        for key, data in entries]}}]]]}
    return f'<html><head><meta property="og:title" content="python &#xb7; 2.4M threads" /></head>' \
           f'<body>{extra}<script {attrs}>{json.dumps(blob)}</script></body></html>'


def test_ssr_prefetched_and_og():
    html = _page([("adp_BarcelonaPostPageTargetQueryRelayPreloader_6ab0fd", {"media": {"pk": "1"}})])
    assert ssr.prefetched(html) == {"BarcelonaPostPageTargetQuery": {"media": {"pk": "1"}}}
    assert ssr.og_meta(html)["og:title"] == "python · 2.4M threads"
    html = _page([("adp_XQueryRelayPreloader_1", {"a": 1})], attrs='data-sjs type="application/json"')
    assert ssr.prefetched(html) == {"XQuery": {"a": 1}}
    assert ssr.prefetched("<html>no data</html>") == {}


def test_tag_counts():
    assert discovery.tag_counts({"og:title": "python · 2.4M threads",
                                 "og:description": "9.3K recent threads · Discover conversations"}) == (2_400_000, 9_300)
    assert discovery.tag_counts({"og:title": "arsenalthreads · 2,812 threads",
                                 "og:description": "8 recent threads · Discover"}) == (2812, 8)
    assert discovery.tag_counts({"og:title": "zzqq", "og:description": "Discover conversations"}) == (None, None)


# ---- users and posts (ported, public fixtures) ------------------------------------------

def test_profile_zuck():
    out = P.profile(load("profile_zuck")["user"])
    assert out["id"] == "63055343223" and out["username"] == "zuck"
    assert out["full_name"] == "Mark Zuckerberg" and out["link"] == "https://www.threads.com/@zuck"
    assert isinstance(out["follower_count"], int) and out["follower_count"] > 1_000_000
    assert out["is_verified"] is True and out["is_private"] is False
    assert "s640x640" in out["profile_picture"]
    assert out["topics"] and out["topics"][0]["name"] == "AI Threads"
    assert list(out)[:4] == ["id", "username", "full_name", "link"]


def test_profile_bio_links():
    out = P.profile(load("profile_mosseri")["user"])
    assert out["bio_links"] == [{"link": "http://mosseri.net/", "title": None, "is_verified": False}]


def test_hovercard_missing_user_is_none():
    assert load("hovercard_missing")["user"] is None
    assert P.user_ref(None) is None and P.profile(None) is None


def test_text_post():
    out = P.post(load("post_text")["media"])
    assert out["id"] == "3988481471392330087" and out["code"] == "DdZ7sQvkTFn"
    assert out["link"] == "https://www.threads.com/@zuck/post/DdZ7sQvkTFn"
    assert out["type"] == "text" and out["media"] is None
    assert out["text"].startswith("Muse for Mac is out today!")
    assert out["published_at"] == "2026-09-17T22:27:44Z"
    stats = out["stats"]
    assert all(isinstance(stats[k], int) for k in ("like_count", "reply_count", "repost_count", "quote_count", "share_count"))
    assert out["links"] == [{"link": "http://ai.meta.com/muse/download", "display_text": "ai.meta.com/muse…"}]
    assert out["author"]["username"] == "zuck" and out["reply_control"] == "everyone"


def test_repost_wrapper():
    out = P.post(load("post_repost")["media"])
    assert out["type"] == "repost" and out["media"] is None and out["text"] is None
    inner = out["reposted_post"]
    assert inner["author"]["username"] == "meta" and inner["type"] == "video"
    assert inner["reposted_post"] is None


def test_reply_post():
    out = P.post(load("post_reply")["media"])
    assert out["is_reply"] is True
    assert out["replied_to_user"]["username"] == "merab.dvalishvili"
    assert out["thread_author"]["username"] == "merab.dvalishvili"


def test_missing_post_is_none():
    assert load("post_missing")["media"] is None
    assert P.post(None) is None and P.post({}) is None


def test_post_never_crashes_on_partial_input():
    partial = {"pk": "3988481471392330087", "text_post_app_info": None, "user": "garbage", "caption": [],
               "image_versions2": {"candidates": [None, {"url": ""}]}, "carousel_media": "x", "video_versions": [{}],
               "taken_at": "not a number"}
    out = P.post(partial)
    assert out["id"] == "3988481471392330087" and out["code"] == "DdZ7sQvkTFn"
    assert out["author"] is None and out["media"] is None and out["published_at"] is None
    assert out["link"] == "https://www.threads.com/t/DdZ7sQvkTFn"


def test_unwrap_link():
    assert P.unwrap_link("https://l.threads.com/?u=https%3A%2F%2Fwww.tiobe.com%2Ftiobe-index%2F&e=AT") == \
        "https://www.tiobe.com/tiobe-index/"
    assert P.unwrap_link("https://example.com/a") == "https://example.com/a"
    assert P.unwrap_link("") is None


def test_profile_tab_threads_and_self_thread_chains():
    posts = load("tab_posts")["mediaData"]
    threads = P.threads_list(posts["edges"])
    assert len(threads) == 6 and all(t["posts"][0]["author"]["username"] == "zuck" for t in threads)
    assert sum(len(t["posts"]) for t in threads) == 15
    chain = next(t for t in threads if len(t["posts"]) > 1)
    assert all(p["is_reply"] is True for p in chain["posts"][1:])
    cursor, more = P.page_info(posts)
    assert more is True and cursor


def test_malformed_edges_are_skipped():
    assert P.threads_list([None, 1, {}, {"node": {"thread_items": [{"post": None}]}}]) == []
    assert P.page_info(None) == (None, False)
    assert P.page_info({"page_info": {"has_next_page": True, "end_cursor": ""}}) == (None, False)


# ---- the transport, with the curl session replaced --------------------------------------

class FakeResponse:
    def __init__(self, status: int, text: str, url: str = ""):
        self.status_code = status
        self.text = text
        self.url = url


class FakeSession:
    """Stands in for curl_cffi's Session: answers from a list and records each send."""

    def __init__(self, answers: list):
        self.answers = list(answers)
        self.sent: list[tuple[str, str]] = []
        self._th_csrf = "c" * 32
        self._th_lsd = "AVlsd"

    def _answer(self, method, url):
        self.sent.append((method, url))
        answer = self.answers.pop(0)
        if isinstance(answer, Exception):
            raise answer
        return answer

    def post(self, url, **_kwargs):
        return self._answer("POST", url)

    def get(self, url, **_kwargs):
        return self._answer("GET", url)

    def close(self):
        pass


@pytest.fixture
def transport(monkeypatch):
    """Install a fake session; sleeping fails the test (a retry would sleep first)."""

    def install(*answers):
        session = FakeSession(list(answers))
        monkeypatch.setattr(fetch, "_session", lambda: session)

        def no_sleep(seconds):
            raise AssertionError(f"slept {seconds}s: a block or error must not be retried")

        monkeypatch.setattr(fetch.time, "sleep", no_sleep)
        return session

    return install


@pytest.mark.parametrize("answer", [
    FakeResponse(403, "<html>Page Not Found</html>"),
    FakeResponse(429, "{}"),
    FakeResponse(401, "{}"),
    FakeResponse(200, "<!DOCTYPE html><html>login</html>"),
], ids=["403", "429", "401", "html-body"])
def test_a_blocked_graphql_call_raises_at_once_after_one_request(transport, answer):
    session = transport(answer, FakeResponse(200, '{"data": {"user": {}}}'))
    with pytest.raises(fetch.ThreadsBlocked):
        fetch.graphql("BarcelonaUsernameHovercardImplDirectQuery", username="zuck")
    assert len(session.sent) == 1


def test_a_blocked_page_raises_at_once_after_one_request(transport):
    session = transport(FakeResponse(429, "slow down"), FakeResponse(200, "<html></html>"))
    with pytest.raises(fetch.ThreadsBlocked):
        fetch.get_page("/@zuck/post/DdZ7sQvkTFn", label="post")
    assert len(session.sent) == 1


def test_an_execution_error_is_not_retried(transport):
    # A stale doc_id answers like this every time: retrying spends budget for nothing.
    session = transport(FakeResponse(200, '{"errors": [{"message": "execution error"}], "data": null}'),
                        FakeResponse(200, '{"data": {"user": {}}}'))
    with pytest.raises(fetch.ThreadsExecutionError, match="BarcelonaUsernameHovercardImplDirectQuery"):
        fetch.graphql("BarcelonaUsernameHovercardImplDirectQuery", username="zuck")
    assert len(session.sent) == 1


def test_a_page_without_its_data_is_fetched_once(transport):
    session = transport(FakeResponse(200, "<html>shell</html>", "https://www.threads.com/@zuck/post/x"),
                        FakeResponse(200, "<html>shell</html>", "https://www.threads.com/@zuck/post/x"))
    with pytest.raises(fetch.ThreadsUpstreamError, match="without its data"):
        ssr.load("/@zuck/post/x", label="post", required="BarcelonaPostPageDownwardQuery")
    assert len(session.sent) == 1


def test_a_transport_error_keeps_its_cause(transport):
    cause = ConnectionError("connection reset")
    transport(cause)
    with pytest.raises(fetch.ThreadsUpstreamError, match="ConnectionError: connection reset") as raised:
        fetch.graphql("BarcelonaUsernameHovercardImplDirectQuery", username="zuck")
    assert raised.value.__cause__ is cause


def test_a_body_that_is_not_json_keeps_its_parse_error(transport):
    transport(FakeResponse(200, '{"data": '))
    with pytest.raises(fetch.ThreadsUpstreamError, match="could not parse JSON from") as raised:
        fetch.graphql("BarcelonaUsernameHovercardImplDirectQuery", username="zuck")
    assert isinstance(raised.value.__cause__, ValueError)
    assert str(raised.value.__cause__) in str(raised.value)


def test_parallel_calls_raise_the_first_failure_and_report_the_others(capsys):
    def first():
        raise fetch.ThreadsBlocked("HTTP 429 on A")

    def second():
        raise fetch.ThreadsUpstreamError("HTTP 500 on B")

    with pytest.raises(fetch.ThreadsBlocked, match="on A"):
        fetch.run_parallel([first, second])
    err = capsys.readouterr().err
    assert err.startswith("observe-warning: threads:") and "ThreadsUpstreamError: HTTP 500 on B" in err


def test_the_request_hook_runs_before_every_send_and_can_stop_it(transport, monkeypatch):
    session = transport(FakeResponse(200, '{"data": {"user": {"pk": "1"}}}'))
    seen = []
    monkeypatch.setattr(fetch, "before_request", lambda kind, url: seen.append((kind, url)))
    fetch.graphql("BarcelonaUsernameHovercardImplDirectQuery", username="zuck")
    assert seen == [("graphql", fetch.GRAPHQL_URL)] and len(session.sent) == 1

    class BudgetSpent(Exception):
        pass

    def spent(kind, url):
        raise BudgetSpent(url)

    monkeypatch.setattr(fetch, "before_request", spent)
    with pytest.raises(BudgetSpent):
        fetch.get_page("/@zuck", label="user")
    assert len(session.sent) == 1  # nothing more was sent


# ---- no swallowed errors ----------------------------------------------------------------

def test_a_failed_session_close_is_reported(monkeypatch, capsys):
    class Unclosable:
        def close(self):
            raise OSError("handle busy")

    monkeypatch.setattr(fetch._local, "session", Unclosable(), raising=False)
    fetch._drop_session()
    err = capsys.readouterr().err
    assert err.startswith("observe-warning: threads:") and "OSError: handle busy" in err
    assert fetch._local.session is None


def test_a_failed_debug_dump_is_reported(monkeypatch, tmp_path, capsys):
    blocker = tmp_path / "not-a-dir"
    blocker.write_text("x")
    monkeypatch.setenv("THREADS_DEBUG_DIR", str(blocker))
    fetch.dump_debug("blocked_x", "body")
    err = capsys.readouterr().err
    assert err.startswith("observe-warning: threads:") and "blocked_x" in err


def test_a_data_block_that_is_not_json_is_reported(capsys):
    bad = '<script type="application/json" data-sjs>{not json</script>'
    html = _page([("adp_XQueryRelayPreloader_1", {"a": 1})], extra=bad)
    assert ssr.prefetched(html) == {"XQuery": {"a": 1}}
    err = capsys.readouterr().err
    assert err.startswith("observe-warning: threads:") and "1 data-sjs block" in err


# ---- configuration ----------------------------------------------------------------------

def test_one_attempt_and_no_backoff():
    assert config.MAX_RETRIES == 1 and config.RETRY_BACKOFF == 0
    assert ssr.PAGE_ATTEMPTS == 1


def test_no_proxy_is_taken_from_the_environment(monkeypatch):
    monkeypatch.setenv("THREADS_PROXY", "http://proxy.invalid:8080")
    assert config.threads_proxy() is None and config.threads_fallback_proxy() is None
    fetch._drop_session()
    session = fetch._session()  # a real curl_cffi session; nothing is sent
    try:
        assert not session.proxies
    finally:
        fetch._drop_session()


# ---- tag search in one request ----------------------------------------------------------

def test_search_surfaces_and_a_tag_search_is_one_request_by_default(monkeypatch):
    calls = []

    def fake_graphql(name, **variables):
        calls.append((name, variables))
        return {"searchResults": {"edges": []}}

    def no_page(*_args, **_kwargs):
        raise AssertionError("the /tag/ page must not be fetched unless counts are asked for")

    monkeypatch.setattr(discovery, "graphql", fake_graphql)
    monkeypatch.setattr(discovery, "load", no_page)
    discovery.search_posts("SpaceX")
    discovery.search_posts("SpaceX", sort="recent")
    out = discovery.search_tag({"name": "ai", "id": None})
    surfaces = [(name.replace("Barcelona", ""), v["search_surface"], v.get("recent")) for name, v in calls]
    assert surfaces == [("SearchResultsRefetchableQuery", "default", 0), ("SearchResultsRefetchableQuery", "default", 1),
                        ("SearchResultsRefetchableQuery", "tags", 0)]
    assert out["tag"]["thread_count"] is None and out["threads"] == []


def test_a_tag_search_asked_for_counts_still_reads_the_tag_page(monkeypatch):
    monkeypatch.setattr(discovery, "graphql", lambda name, **v: {"searchResults": {"edges": []}})
    monkeypatch.setattr(discovery, "load",
                        lambda *a, **k: ({}, '<meta property="og:title" content="ai · 1.2M threads" />'))
    assert discovery.search_tag({"name": "ai", "id": None}, counts=True)["tag"]["thread_count"] == 1_200_000
