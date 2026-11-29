"""The facebook_page scraper program, at its boundary with facebook-gql-scraper: the
library's session and timeline are replaced by stand-ins that serve the recorded VTV24
timeline, so nothing here talks to Facebook. What is checked is the scraper contract:
exit code, output file, requests file and stderr.
"""

from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace

import facebook_gql_scraper as fgs
import pytest

from observe import corpus
from observe.ingest.scrapers import facebook_page as scraper

from facebook_anon_responses import GRAPHQL_URL, NOT_REFUSALS, REFUSALS
from facebook_captures import raw_items


def timeline() -> list[dict]:
    """The recorded posts, newest first, each 2 hours older than the last, so every post
    has its own creation time and a cursor can sit exactly on any one of them."""
    posts = sorted(
        raw_items(corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path),
        key=lambda post: post["creation_time"],
        reverse=True,
    )
    newest = posts[0]["creation_time"]
    return [{**post, "creation_time": newest - n * 7200} for n, post in enumerate(posts)]


def iso(epoch: int) -> str:
    return datetime.fromtimestamp(epoch, tz=timezone.utc).isoformat().replace("+00:00", "Z")


class Session:
    """What the program needs from requests.Session: a send() answering 200."""

    def send(self, request, **kwargs):
        return SimpleNamespace(status_code=200, url="https://www.facebook.com/", headers={}, text="")


@pytest.fixture
def library(monkeypatch):
    """Installs a timeline; every post served costs one request. ``fail_after`` raises
    the given exception once that many posts have been served."""

    def install(posts, fail_after=None, error=None, context_error=None, session=None):
        context_args = {}

        class Context:
            def __init__(self, **kwargs):
                context_args.update(kwargs)
                if context_error is not None:
                    raise context_error
                self.session = session if session is not None else Session()

        class Profile:
            def __init__(self, ctx):
                self.ctx = ctx

            @classmethod
            def from_username(cls, ctx, username):
                return cls(ctx)

            def get_posts(self):
                for n, post in enumerate(posts):
                    if n == fail_after:
                        raise error
                    self.ctx.session.send(None)
                    yield SimpleNamespace(_data=post)

        monkeypatch.setattr(fgs, "FacebookContext", Context)
        monkeypatch.setattr(fgs, "Profile", Profile)
        return context_args

    monkeypatch.setattr(scraper, "REQUEST_DELAY_SECONDS", 0)
    return install


@pytest.fixture
def program(tmp_path, monkeypatch):
    """Runs the program; returns its exit code, items, cursor lines and requests file."""
    requests_file = tmp_path / "requests"
    monkeypatch.setenv("OBSERVE_REQUESTS_FILE", str(requests_file))

    def run(cursor=None, budget=None, credentials=None):
        if budget is not None:
            monkeypatch.setenv("OBSERVE_REQUEST_BUDGET", str(budget))
        output = tmp_path / "out.jsonl"
        if credentials is None:
            credentials = tmp_path / "c.json"
            credentials.write_text("[]")
        argv = ["--ref", "tintucvtv24", "--output", str(output), "--credentials", str(credentials)]
        if cursor:
            argv += ["--cursor", cursor]
        code = scraper.main(argv)
        lines = [json.loads(l) for l in output.read_text("utf-8").splitlines()] if output.exists() else []
        return SimpleNamespace(
            code=code,
            items=[l["item"] for l in lines if "item" in l],
            cursors=[l["cursor"] for l in lines if "cursor" in l],
            requests=requests_file.read_text().strip() if requests_file.exists() else None,
        )

    return run


# --- when the cursor moves -------------------------------------------------------------


def test_a_read_reaching_the_end_of_the_timeline_advances_the_cursor(library, program, capfd):
    posts = timeline()
    library(posts)

    result = program(budget=40)

    assert (result.code, len(result.items)) == (0, 15)
    assert result.cursors == [iso(posts[0]["creation_time"])]
    assert "observe-warning" not in capfd.readouterr().err


def test_a_read_stops_after_three_posts_in_a_row_that_were_already_stored(library, program):
    posts = timeline()
    library(posts)

    # Cursor at posts[2]: posts[2] (same time as the cursor), [3] and [4] were stored by
    # an earlier run, so the read stops there instead of paging further back.
    result = program(cursor=iso(posts[2]["creation_time"]), budget=40)

    assert result.code == 0
    # Stored posts already fetched are still written: their engagement refresh is free.
    assert [p["id"] for p in result.items] == [p["id"] for p in posts[:5]]
    assert result.cursors == [iso(posts[0]["creation_time"])]
    assert result.requests == "5"


def test_a_run_with_nothing_new_stops_after_three_posts(library, program):
    posts = timeline()
    library(posts)

    result = program(cursor=iso(posts[0]["creation_time"]), budget=40)

    assert (result.code, len(result.items), result.requests) == (0, 3, "3")
    assert result.cursors == [iso(posts[0]["creation_time"])]


def test_a_pinned_old_post_on_top_does_not_stop_the_read(library, program):
    posts = timeline()
    pinned = {**posts[-1], "id": "pinned"}
    library([pinned, *posts])

    result = program(cursor=iso(posts[2]["creation_time"]), budget=40)

    assert [p["id"] for p in result.items] == ["pinned", *[p["id"] for p in posts[:5]]]
    assert result.cursors == [iso(posts[0]["creation_time"])]


def test_a_first_run_stopped_at_the_post_limit_sets_the_cursor(library, program, monkeypatch):
    # No backfill: following starts from the newest post.
    posts = timeline()
    library(posts)
    monkeypatch.setattr(scraper, "MAX_POSTS", 4)

    result = program(budget=40)

    assert (result.code, len(result.items)) == (0, 4)
    assert result.cursors == [iso(posts[0]["creation_time"])]


def test_a_first_run_stopped_by_the_request_budget_sets_the_cursor(library, program):
    posts = timeline()
    library(posts)

    result = program(budget=3)

    assert (result.code, len(result.items), result.requests) == (0, 3, "3")
    assert result.cursors == [iso(posts[0]["creation_time"])]


def test_stopping_at_the_post_limit_advances_a_stored_cursor_and_warns_of_the_gap(
    library, program, monkeypatch, capfd
):
    # Freshness beats completeness: a stale cursor must not stick forever.
    posts = timeline()
    library(posts)
    monkeypatch.setattr(scraper, "MAX_POSTS", 4)

    result = program(cursor=iso(posts[-1]["creation_time"]), budget=40)

    assert (result.code, len(result.items)) == (0, 4)
    assert result.cursors == [iso(posts[0]["creation_time"])]
    err = capfd.readouterr().err
    assert "observe-warning: tintucvtv24:" in err and "older unread posts may have been missed" in err


def test_stopping_at_the_request_budget_keeps_the_cursor_and_says_so(library, program, capfd):
    posts = timeline()
    library(posts)

    result = program(cursor=iso(posts[-1]["creation_time"]), budget=3)

    assert (result.code, len(result.items), result.cursors, result.requests) == (0, 3, [], "3")
    assert "observe-warning: tintucvtv24: read stopped early" in capfd.readouterr().err


@pytest.mark.parametrize("stored", [False, True], ids=["first run", "stored cursor"])
def test_a_budget_spent_before_any_post_was_read_is_a_warning_not_a_failure(
    library, program, capfd, stored
):
    posts = timeline()
    library(posts)

    result = program(cursor=iso(posts[0]["creation_time"]) if stored else None, budget=0)

    assert (result.code, result.items, result.cursors, result.requests) == (0, [], [], "0")
    assert "observe-warning: tintucvtv24: read stopped early" in capfd.readouterr().err


def test_a_failure_before_any_post_was_read_keeps_its_exit_code(library, program):
    library(timeline(), fail_after=0, error=fgs.ProfileNotFoundError("gone"))

    assert program(budget=40).code == 4


def test_a_post_with_a_creation_time_too_large_for_a_date_is_still_written(library, program):
    posts = timeline()
    posts[1] = {**posts[1], "creation_time": 10**30}
    library(posts)

    result = program(budget=40)

    assert (result.code, len(result.items)) == (0, 15)
    assert result.cursors == [iso(posts[0]["creation_time"])]


# --- requests are always reported ------------------------------------------------------


def test_an_unexpected_error_keeps_the_real_request_count_and_exits_1(library, program, capfd):
    library(timeline(), fail_after=2, error=ZeroDivisionError("library bug"))

    result = program(budget=40)

    assert (result.code, len(result.items), result.cursors, result.requests) == (1, 2, [], "2")
    assert "ZeroDivisionError: library bug" in capfd.readouterr().err


def test_when_the_count_cannot_be_known_nothing_is_reported(library, program, capfd):
    # The library blew up while setting up: it may have sent requests no counter saw.
    library(timeline(), context_error=ZeroDivisionError("library bug"))

    result = program(budget=40)

    assert (result.code, result.requests) == (1, None)
    assert "ZeroDivisionError: library bug" in capfd.readouterr().err


def test_a_session_that_expires_keeps_its_count(library, program):
    library(timeline(), fail_after=2, error=fgs.SessionExpiredError("logged out"))

    result = program(budget=40)

    assert (result.code, result.requests, result.cursors) == (2, "2", [])


def test_a_rate_limit_the_library_reports_itself_exits_3_and_keeps_the_cursor(library, program):
    # A "Rate limit exceeded" GraphQL error without the codes the request counter knows.
    library(timeline(), fail_after=2, error=fgs.RateLimitExceededError("Rate limit exceeded"))

    result = program(budget=40)

    assert (result.code, result.requests, result.cursors) == (3, "2", [])


def test_a_cookie_file_that_cannot_be_loaded_reports_zero_requests(library, program):
    library(timeline(), context_error=FileNotFoundError("c.json"))

    result = program(budget=40)

    assert (result.code, result.requests) == (1, "0")


# --- where the library keeps its state ---------------------------------------------------


def test_the_library_state_file_goes_in_the_state_folder_because_the_cookies_are_read_only(
    library, program, tmp_path, monkeypatch
):
    state_dir = tmp_path / "scraper-state"
    state_dir.mkdir()
    monkeypatch.setenv("OBSERVE_SCRAPER_STATE_DIR", str(state_dir))
    context_args = library([])

    program()

    state_file = Path(context_args["state_file"])
    assert state_file.parent == state_dir
    assert state_file.name.startswith("c-") and state_file.name.endswith(".state.json")
    assert context_args["cookies_file"] == str(tmp_path / "c.json")


def test_each_cookie_file_has_its_own_state_file_even_when_their_names_match(
    library, program, tmp_path, monkeypatch
):
    # The state holds the account's fb_dtsg token: two accounts must never share one.
    monkeypatch.setenv("OBSERVE_SCRAPER_STATE_DIR", str(tmp_path / "scraper-state"))
    context_args = library([])

    def state_file(credentials, cookies="[]"):
        credentials.parent.mkdir(parents=True, exist_ok=True)
        credentials.write_text(cookies)
        program(credentials=credentials)
        return context_args["state_file"]

    first = state_file(tmp_path / "a" / "burner.json")
    assert state_file(tmp_path / "a" / "burner.json") == first
    assert state_file(tmp_path / "b" / "burner.json") != first
    assert state_file(tmp_path / "a" / "burner.txt") != first


def test_renewed_cookies_get_a_fresh_state_file(library, program, tmp_path, monkeypatch):
    # Seen live on 2026-11-10: the old session's fb_dtsg token, sent with renewed cookies
    # from the same path, made Facebook answer with something that wasn't JSON.
    monkeypatch.setenv("OBSERVE_SCRAPER_STATE_DIR", str(tmp_path / "scraper-state"))
    context_args = library([])
    cookies = tmp_path / "burner.json"

    cookies.write_text('[{"name": "xs", "value": "old-session"}]')
    program(credentials=cookies)
    expired = context_args["state_file"]
    cookies.write_text('[{"name": "xs", "value": "new-session"}]')
    program(credentials=cookies)

    assert context_args["state_file"] != expired


def test_an_unreadable_cookie_file_fails_before_any_request(library, program, tmp_path, capfd):
    library(timeline())

    result = program(credentials=tmp_path / "missing.json")

    assert (result.code, result.requests) == (1, "0")
    assert "cannot load cookies" in capfd.readouterr().err


# --- first-run operation discovery, as seen live on 2026-11-06 -------------------------
#
# With no cached doc ids the library downloads Facebook's script bundles through the same
# session, swallows any exception per script, and raises LookupError if none yielded the
# operation. The real script host from that run is used here.

SCRIPT_URL = "https://static.xx.fbcdn.net/rsrc.php/v4/yR/r/aer9HzndJS_.js"
PAGE_URL = "https://www.facebook.com/tintucvtv24"


class Discovery:
    """A Profile whose lookup behaves like the library's discovery: script errors are
    swallowed, and LookupError follows when the operation was never found."""

    scripts = 0
    page_requests = 1
    swallows_page_errors = False
    finds_operation = True
    posts: list = []

    def __init__(self, ctx):
        self.ctx = ctx

    @classmethod
    def from_username(cls, ctx, username):
        for _ in range(cls.page_requests):
            try:
                ctx.session.send(SimpleNamespace(url=PAGE_URL))
            except Exception:
                if not cls.swallows_page_errors:
                    raise
        for _ in range(cls.scripts):
            try:
                ctx.session.send(SimpleNamespace(url=SCRIPT_URL))
            except Exception:  # the library logs this and tries the next script
                pass
        if not cls.finds_operation:
            raise LookupError("Could not discover the operation")
        return cls(ctx)

    def get_posts(self):
        for post in self.posts:
            self.ctx.session.send(SimpleNamespace(url="https://web.facebook.com/api/graphql/"))
            yield SimpleNamespace(_data=post)


@pytest.fixture
def discovery(library, monkeypatch):
    def install(session=None, **settings):
        library([], session=session)
        monkeypatch.setattr(fgs, "Profile", type("Profile", (Discovery,), settings))

    return install


def test_downloading_script_bundles_does_not_spend_the_account_budget(discovery, program):
    # Live, 9 script downloads used up a budget of 10 before any post was read.
    posts = timeline()[:3]
    discovery(scripts=40, posts=posts)

    result = program(budget=10)

    assert (result.code, len(result.items)) == (0, 3)
    assert result.requests == "4"  # the page and 3 timeline requests; no scripts


def test_a_budget_spent_during_discovery_is_reported_as_a_spent_budget(library, program, capfd, monkeypatch):
    # The library swallows BudgetSpent per request and fails with LookupError afterwards.
    class SwallowingProfile(Discovery):
        @classmethod
        def from_username(cls, ctx, username):
            for _ in range(3):
                try:
                    ctx.session.send(SimpleNamespace(url=PAGE_URL))
                except Exception:
                    pass
            raise LookupError("Could not discover the operation")

    library([])
    monkeypatch.setattr(fgs, "Profile", SwallowingProfile)

    result = program(budget=2)

    assert (result.code, result.cursors, result.requests) == (0, [], "2")
    assert "observe-warning" in capfd.readouterr().err


def test_a_discovery_failure_with_budget_left_is_an_error_naming_it(discovery, program, capfd):
    discovery(finds_operation=False)

    result = program(budget=10)

    assert result.code == 1
    assert "Could not discover" in capfd.readouterr().err


def test_runaway_script_downloads_stop_at_the_cap(discovery, program, monkeypatch, capfd):
    monkeypatch.setattr(scraper, "MAX_STATIC_DOWNLOADS", 5)
    discovery(scripts=8, finds_operation=False)

    result = program(budget=10)

    assert result.code == 1
    assert result.requests == "1"
    assert "cap of 5 script downloads was hit" in capfd.readouterr().err


class RecordingSession:
    """Answers 200, or ``answers[url]`` when given; records every request that went out."""

    def __init__(self, answers=None):
        self.answers = answers or {}
        self.sent = []

    def send(self, request, **kwargs):
        url = getattr(request, "url", None) or "https://www.facebook.com/"
        self.sent.append(url)
        status, location = self.answers.get(url, (200, None))
        return SimpleNamespace(status_code=status, url=url, headers={"location": location} if location else {}, text="")


@pytest.mark.parametrize("answer", [(429, None), (302, "https://www.facebook.com/checkpoint/828281030927956/")],
                         ids=["429", "checkpoint"])
def test_a_rate_limit_from_the_script_host_swallowed_by_discovery_exits_3(discovery, program, capfd, answer):
    discovery(session=RecordingSession({SCRIPT_URL: answer}), scripts=4, finds_operation=False)

    result = program(budget=10)

    assert result.code == 3
    assert "rate limited" in capfd.readouterr().err


def test_a_rate_limit_swallowed_by_discovery_exits_3(library, program, capfd, monkeypatch):
    class SwallowingProfile(Discovery):
        @classmethod
        def from_username(cls, ctx, username):
            try:
                ctx.session.send(SimpleNamespace(url=PAGE_URL))
            except Exception:
                pass
            raise LookupError("Could not discover the operation")

    library([], session=RecordingSession({PAGE_URL: (429, None)}))
    monkeypatch.setattr(fgs, "Profile", SwallowingProfile)

    result = program(budget=10)

    assert (result.code, result.requests) == (3, "1")
    assert "rate limited" in capfd.readouterr().err


@pytest.mark.parametrize("answers, budget", [
    ({PAGE_URL: (429, None)}, 10),
    ({}, 0),
], ids=["rate limited", "budget spent"])
def test_after_a_stop_no_further_request_goes_out(discovery, program, answers, budget):
    # Discovery keeps looping over scripts after a swallowed stop: on a flagged account,
    # none of those may reach Facebook.
    session = RecordingSession(answers)
    discovery(session=session, scripts=20, swallows_page_errors=True, finds_operation=False)

    program(budget=budget)

    assert session.sent == ([PAGE_URL] if budget else [])


def test_after_the_script_cap_no_further_download_goes_out(discovery, program, monkeypatch):
    monkeypatch.setattr(scraper, "MAX_STATIC_DOWNLOADS", 5)
    session = RecordingSession()
    discovery(session=session, scripts=8, page_requests=1, finds_operation=False)

    program(budget=10)

    assert session.sent == [PAGE_URL] + [SCRIPT_URL] * 5


def test_a_request_to_an_unknown_host_is_charged_to_the_budget(library, program):
    # Only the known static host is free; anything else counts, to stay on the safe side.
    posts = timeline()[:2]
    library(posts)  # its requests carry no url at all

    result = program(budget=10)

    assert result.requests == "2"


# --- anonymous mode (docs/specs/facebook-anonymous.md, "Scraper") ---------------------------
#
# The leased credential file decides the mode: an egress file (the facebook_anon pool's
# "account") reads logged out. Facebook's refusals are the reconstructed responses of
# facebook_anon_responses, served through the session the way the library would get them.


@pytest.fixture
def egress(tmp_path):
    path = tmp_path / "egress-default.json"
    path.write_text('{"egress": "direct"}')
    return path


class AnonymousSession:
    """Answers each post's request 200 (an empty GraphQL page), and ``refusal`` to the request
    made after ``refuse_after`` posts."""

    def __init__(self):
        self.refusal = None
        self.sent = []

    def send(self, request, **kwargs):
        url = getattr(request, "url", None) or GRAPHQL_URL
        self.sent.append(url)
        if getattr(request, "refusal", False):
            return self.refusal
        return SimpleNamespace(status_code=200, url=url, headers={}, text='{"data": {"node": {}}}')


@pytest.fixture
def anonymous(library, monkeypatch):
    """Installs a timeline whose read gets an extra answer after ``refuse_after`` posts: the
    named refusal (the request counter must stop the read there), or any ``answer``, after
    which the library may raise ``library_error`` itself (an error it found in a body the
    counter let through)."""

    def install(posts, refusal=None, refuse_after=None, answer=None, library_error=None):
        session = AnonymousSession()
        context_args = library(posts, session=session)
        if refusal is not None:
            answer = REFUSALS[refusal][0]
        if answer is not None:
            session.refusal = answer

            class Profile:
                def __init__(self, ctx):
                    self.ctx = ctx

                @classmethod
                def from_username(cls, ctx, username):
                    return cls(ctx)

                def get_posts(self):
                    for n, post in enumerate(posts):
                        if n == refuse_after:
                            self.ctx.session.send(SimpleNamespace(url=answer.url, refusal=True))
                            if refusal is not None:
                                raise AssertionError("the request counter should have stopped the read")
                            if library_error is not None:
                                raise library_error
                        self.ctx.session.send(SimpleNamespace(url=GRAPHQL_URL))
                        yield SimpleNamespace(_data=post)

            monkeypatch.setattr(fgs, "Profile", Profile)
        return context_args

    return install


def test_an_egress_file_reads_logged_out_with_its_own_state_file(anonymous, program, egress, tmp_path, monkeypatch):
    state_dir = tmp_path / "scraper-state"
    monkeypatch.setenv("OBSERVE_SCRAPER_STATE_DIR", str(state_dir))
    posts = timeline()
    context_args = anonymous(posts)

    result = program(credentials=egress, budget=40)

    assert (result.code, len(result.items)) == (0, 15)
    assert context_args.get("cookies_file") is None
    assert context_args["state_file"] == str(state_dir / "anonymous-egress-default.state.json")


def test_a_cookie_file_still_reads_logged_in(anonymous, program, tmp_path):
    context_args = anonymous(timeline())

    program(budget=40)

    assert context_args["cookies_file"] == str(tmp_path / "c.json")


@pytest.mark.parametrize("refusal", sorted(REFUSALS))
def test_each_refusal_exits_3_with_a_warning_and_keeps_the_posts_already_read(
    anonymous, program, egress, capfd, refusal
):
    posts = timeline()
    anonymous(posts, refusal=refusal, refuse_after=4)

    result = program(credentials=egress, cursor=iso(posts[-1]["creation_time"]), budget=40)

    assert result.code == 3
    assert [p["id"] for p in result.items] == [p["id"] for p in posts[:4]]
    assert result.cursors == []  # the account run reads from the top
    assert result.requests == "5"
    _, kind, quoted = REFUSALS[refusal]
    [warning] = [l for l in capfd.readouterr().err.splitlines() if l.startswith("observe-warning:")]
    assert warning.startswith(f"observe-warning: tintucvtv24: anonymous read refused ({kind}): ")
    assert quoted in warning


def test_the_refused_request_is_counted(anonymous, program, egress):
    posts = timeline()
    anonymous(posts, refusal="http_429", refuse_after=1)

    result = program(credentials=egress, budget=40)

    assert (result.code, result.requests) == (3, "2")


def test_a_refusal_on_a_first_run_keeps_its_posts_and_sets_no_cursor(anonymous, program, egress):
    posts = timeline()
    anonymous(posts, refusal="login_required", refuse_after=2)

    result = program(credentials=egress, budget=40)

    assert (result.code, len(result.items), result.cursors) == (3, 2, [])


def test_logged_in_a_rate_limit_exits_3_without_the_anonymous_warning(anonymous, program, capfd):
    posts = timeline()
    anonymous(posts, refusal="rate_limit_1675004", refuse_after=2)

    result = program(budget=40)

    assert (result.code, len(result.items)) == (3, 2)
    assert "observe-warning" not in capfd.readouterr().err


def test_logged_out_the_cursor_moves_when_the_read_reaches_stored_posts(anonymous, program, egress, capfd):
    posts = timeline()
    anonymous(posts)

    result = program(credentials=egress, cursor=iso(posts[2]["creation_time"]), budget=40)

    assert (result.code, len(result.items)) == (0, 5)
    assert result.cursors == [iso(posts[0]["creation_time"])]
    assert "observe-warning" not in capfd.readouterr().err


def test_logged_out_a_timeline_ending_before_the_stored_posts_falls_back(anonymous, program, egress, capfd):
    # Logged out, Facebook may serve only the newest post (research, section 3): the end of
    # what it served is not the end of the timeline, so the account reads the rest.
    posts = timeline()
    anonymous(posts[:1])

    result = program(credentials=egress, cursor=iso(posts[5]["creation_time"]), budget=40)

    assert (result.code, len(result.items), result.cursors) == (3, 1, [])
    assert "anonymous read refused (timeline_ended): " in capfd.readouterr().err


def test_logged_out_a_timeline_of_only_stored_posts_is_a_normal_read(anonymous, program, egress):
    posts = timeline()
    anonymous(posts[:1])

    result = program(credentials=egress, cursor=iso(posts[0]["creation_time"]), budget=40)

    assert (result.code, result.cursors) == (0, [iso(posts[0]["creation_time"])])


def test_logged_out_a_first_run_sets_the_cursor_however_short(anonymous, program, egress):
    posts = timeline()
    anonymous(posts[:1])

    result = program(credentials=egress, budget=40)

    assert (result.code, result.cursors) == (0, [iso(posts[0]["creation_time"])])


def test_logged_out_a_spent_budget_is_still_a_normal_stop(anonymous, program, egress):
    posts = timeline()
    anonymous(posts)

    result = program(credentials=egress, cursor=iso(posts[-1]["creation_time"]), budget=3)

    assert (result.code, len(result.items), result.cursors) == (0, 3, [])


def test_an_egress_file_for_another_egress_fails_before_any_request(anonymous, program, tmp_path, capfd):
    anonymous(timeline())
    proxy = tmp_path / "egress-proxy.json"
    proxy.write_text('{"egress": "socks5://somewhere"}')

    result = program(credentials=proxy, budget=40)

    assert (result.code, result.requests) == (1, "0")
    assert "egress" in capfd.readouterr().err


@pytest.mark.parametrize("error, kind", [
    (fgs.LoginRequiredError("Login required: Facebook restricts access to this data to authenticated users."),
     "login_required"),
    (fgs.RateLimitExceededError("'Facebook rate limit exceeded."), "rate_limit"),
], ids=["LoginRequiredError", "RateLimitExceededError"])
def test_logged_out_a_refusal_only_the_library_saw_exits_3_with_its_kind(anonymous, program, egress, capfd, error, kind):
    # A body the request counter let through, which the library still classified as a refusal.
    posts = timeline()
    anonymous(posts, refuse_after=2, answer=SimpleNamespace(status_code=200, url=GRAPHQL_URL, headers={},
                                                            text='{"errors": [{"message": "?"}]}'),
              library_error=error)

    result = program(credentials=egress, cursor=iso(posts[-1]["creation_time"]), budget=40)

    assert (result.code, len(result.items), result.cursors) == (3, 2, [])
    assert f"anonymous read refused ({kind}): library: " in capfd.readouterr().err


def test_logged_in_the_library_s_login_required_stays_an_error(anonymous, program):
    posts = timeline()
    anonymous(posts, refuse_after=2, answer=SimpleNamespace(status_code=200, url=GRAPHQL_URL, headers={}, text="{}"),
              library_error=fgs.LoginRequiredError("Login required"))

    assert program(budget=40).code == 1


@pytest.mark.parametrize("name", sorted(NOT_REFUSALS))
def test_logged_out_answers_that_only_look_like_refusals_pass(anonymous, program, egress, name):
    posts = timeline()
    anonymous(posts, refuse_after=1, answer=NOT_REFUSALS[name])

    result = program(credentials=egress, cursor=iso(posts[2]["creation_time"]), budget=40)

    assert result.code == 0


@pytest.mark.parametrize("stored", [False, True], ids=["first run", "stored cursor"])
def test_logged_out_a_timeline_with_no_post_falls_back(anonymous, program, egress, capfd, stored):
    # A new source whose logged-out timeline is empty would otherwise exit 0 forever.
    posts = timeline()
    anonymous([])

    result = program(credentials=egress, cursor=iso(posts[0]["creation_time"]) if stored else None, budget=40)

    assert (result.code, result.items, result.cursors) == (3, [], [])
    assert "anonymous read refused (empty): " in capfd.readouterr().err


def test_logged_out_a_budget_spent_before_any_post_falls_back(anonymous, program, egress, capfd):
    # What the library's endless retries of a refused request look like from here.
    anonymous(timeline())

    result = program(credentials=egress, budget=0)

    assert (result.code, result.items, result.requests) == (3, [], "0")
    assert "anonymous read refused (budget_spent): " in capfd.readouterr().err
