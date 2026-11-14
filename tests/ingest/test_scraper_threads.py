"""The threads scraper program (user mode), at its boundary with threads.com: the vendored
scraper's curl session is replaced by a stand-in answering with upstream's recorded profile tab
(corpus/threads/upstream-190edf73f5, @zuck), so nothing here talks to Threads. Requests go
through the vendored transport and its request hook as in production. What is checked is the
scraper contract: exit code, output lines, cursor, requests file and stderr.

The recorded tab's threads, newest first (root times):
  0  2026-09-17T22:27:44Z    3  2026-09-02T19:26:23Z
  1  2026-09-15T23:01:39Z    4  2026-09-01T17:18:12Z
  2  2026-09-08T18:56:24Z    5  2026-08-31T19:06:16Z
"""

from __future__ import annotations

import copy
import json
from types import SimpleNamespace

import pytest

from observe import corpus
from observe.ingest import job
from observe.ingest.scrapers import threads as scraper
from observe.ingest.vendor.threads_scraper.threads import fetch

ZUCK_ID = "63055343223"
NO_HOOK = fetch.before_request  # the vendored default: the program installs its own per run
HOVERCARD = "BarcelonaUsernameHovercardImplDirectQuery"
TAB = "BarcelonaProfileThreadsTabRefetchableDirectQuery"
TIMES = ["2026-09-17T22:27:44Z", "2026-09-15T23:01:39Z", "2026-09-08T18:56:24Z",
         "2026-09-02T19:26:23Z", "2026-09-01T17:18:12Z", "2026-08-31T19:06:16Z"]


def tab_data() -> dict:
    path = corpus.committed().fixture("threads-upstream-tab_posts").path
    return json.loads(path.read_text("utf-8"))


def answer(data=None, status=200, text=None):
    return SimpleNamespace(status_code=status, text=text if text is not None else json.dumps({"data": data}), url="")


HOVER = answer({"user": {"pk": ZUCK_ID, "username": "zuck"}})


def tab(data=None, more=True):
    data = copy.deepcopy(data or tab_data())
    if not more:
        data["mediaData"]["page_info"] = {"has_next_page": False, "end_cursor": None}
    return answer(data)


class Threads:
    """Stands in for the curl session: answers in order, records (query, variables) sent."""

    def __init__(self, answers):
        self.answers = list(answers)
        self.sent = []
        self._th_csrf, self._th_lsd = "c" * 32, "AVlsd"

    def post(self, url, data=None, **_kwargs):
        self.sent.append((data["fb_api_req_friendly_name"], json.loads(data["variables"])))
        if not self.answers:
            raise AssertionError(f"unexpected request {data['fb_api_req_friendly_name']}")
        reply = self.answers.pop(0)
        if isinstance(reply, Exception):
            raise reply
        return reply

    def get(self, url, **_kwargs):
        raise AssertionError(f"user mode fetches no pages ({url})")

    def close(self):
        pass


@pytest.fixture
def program(tmp_path, monkeypatch):
    """Runs the program against answers; returns exit code, items, cursors, requests, stderr."""
    requests_file = tmp_path / "requests"
    monkeypatch.setenv("OBSERVE_REQUESTS_FILE", str(requests_file))
    monkeypatch.delenv("OBSERVE_REQUEST_BUDGET", raising=False)
    monkeypatch.setattr(scraper, "REQUEST_DELAY_SECONDS", 0)

    def run(*answers, cursor=None, budget=None, ref="zuck", credentials=None):
        session = Threads(answers)
        monkeypatch.setattr(fetch, "_session", lambda: session)
        if budget is not None:
            monkeypatch.setenv("OBSERVE_REQUEST_BUDGET", str(budget))
        output = tmp_path / "out.jsonl"
        argv = ["--mode", "user", "--ref", ref, "--output", str(output)]
        if cursor is not None:
            argv += ["--cursor", cursor if isinstance(cursor, str) else json.dumps(cursor)]
        if credentials is not None:
            argv += ["--credentials", str(credentials)]
        code = scraper.main(argv)
        lines = [json.loads(l) for l in output.read_text("utf-8").splitlines()] if output.exists() else []
        cursors = [l["cursor"] for l in lines if "cursor" in l]
        return SimpleNamespace(
            code=code,
            items=[l["item"] for l in lines if "item" in l],
            cursors=[json.loads(c) if c else c for c in cursors],
            requests=requests_file.read_text().strip() if requests_file.exists() else None,
            sent=session.sent,
        )

    yield run
    # The program's request hook is for its run only.
    assert fetch.before_request is NO_HOOK


def stored(newest: str) -> dict:
    return {"user_id": ZUCK_ID, "newest": newest}


# ---- reading and the cursor ---------------------------------------------------------------

def test_a_first_run_looks_the_handle_up_reads_one_page_and_keeps_the_user_id(program):
    result = program(HOVER, tab())

    assert result.code == 0
    assert [name for name, _ in result.sent] == [HOVERCARD, TAB]
    assert result.sent[1][1]["userID"] == ZUCK_ID and result.sent[1][1]["after"] is None
    assert [i["id"] for i in result.items][:2] == ["3988481471392330087", "3987048990160038468"]
    assert len(result.items) == 6  # one page, no backfill
    assert result.cursors == [stored(TIMES[0])]
    assert result.requests == "2"


def test_a_later_run_reads_with_the_stored_id_and_stops_after_three_stored_threads(program):
    result = program(tab(), cursor=stored(TIMES[1]))

    assert result.code == 0
    assert [name for name, _ in result.sent] == [TAB]  # no lookup: 1 request
    # Thread 0 is new; 1, 2 and 3 are stored (at or before the cursor): stop there.
    assert len(result.items) == 4
    assert result.cursors == [stored(TIMES[0])]
    assert result.requests == "1"


def test_a_pinned_old_thread_does_not_count_towards_the_stop(program):
    data = tab_data()
    edges = data["mediaData"]["edges"]
    pinned = copy.deepcopy(edges[5])
    item = pinned["node"]["thread_items"][0]["post"]
    item["text_post_app_info"]["pinned_post_info"] = {"is_pinned_to_profile": True}
    data["mediaData"]["edges"] = [pinned, *edges]

    result = program(tab(data), cursor=stored(TIMES[0]))

    # The pinned thread, then threads 0, 1, 2 stored: without the rule the read would stop
    # one thread earlier.
    assert len(result.items) == 4
    assert result.cursors == [stored(TIMES[0])]


def test_a_page_of_only_new_threads_reads_the_next_page_up_to_the_limit(program, capsys):
    first = tab_data()
    end_cursor = first["mediaData"]["page_info"]["end_cursor"]

    result = program(tab(first), tab(first), cursor=stored("2026-08-01T00:00:00Z"))

    assert result.code == 0
    assert [name for name, _ in result.sent] == [TAB, TAB]
    assert result.sent[1][1]["after"] == end_cursor
    assert len(result.items) == 12
    assert result.cursors == [stored(TIMES[0])]
    err = capsys.readouterr().err
    assert "observe-warning: zuck: read stopped at the page limit of 2" in err


def test_a_page_with_a_stored_thread_is_the_last_one_read(program):
    # Threads 0-4 new, thread 5 stored: not 3 in a row, but the page reached stored threads,
    # so the next page would be all old: no second request.
    result = program(tab(), tab(), cursor=stored(TIMES[5]))
    assert result.code == 0 and len(result.sent) == 1 and len(result.items) == 6
    assert result.cursors == [stored(TIMES[0])]


def test_the_end_of_the_timeline_stops_the_read(program):
    result = program(tab(more=False), cursor=stored("2026-08-01T00:00:00Z"))
    assert result.code == 0 and len(result.sent) == 1 and len(result.items) == 6
    assert result.cursors == [stored(TIMES[0])]


def test_a_renamed_handle_still_reads_by_id_with_a_warning(program, capsys):
    result = program(tab(), cursor=stored(TIMES[1]), ref="zuck.old")
    assert result.code == 0 and len(result.items) == 4
    err = capsys.readouterr().err
    assert "observe-warning: zuck.old: the account is now @zuck" in err


def test_items_are_the_platform_raw_items_with_the_author_kept(program):
    result = program(HOVER, tab())
    first = result.items[0]
    assert first["posts"][0]["author"] == {"id": ZUCK_ID, "username": "zuck"}
    assert "mentions" not in first["posts"][0]
    assert [len(i["posts"]) for i in result.items] == [1, 4, 1, 1, 4, 4]


# ---- exit codes ---------------------------------------------------------------------------

@pytest.mark.parametrize("reply", [
    answer(status=403, text="<html>Page Not Found</html>"),
    answer(status=429, text="{}"),
    answer(status=200, text="<!DOCTYPE html><html>log in</html>"),
], ids=["403", "429", "html-body"])
def test_a_block_exits_3_after_exactly_one_request(program, reply, capsys):
    result = program(reply, tab(), cursor=stored(TIMES[1]))
    assert result.code == 3
    assert len(result.sent) == 1 and result.requests == "1"
    assert result.items == [] and result.cursors == []
    assert "blocked" in capsys.readouterr().err


def test_a_block_after_the_lookup_counts_both_requests(program):
    result = program(HOVER, answer(status=429, text="{}"))
    assert result.code == 3 and result.requests == "2" and result.cursors == []


def test_an_unknown_handle_exits_4(program, capsys):
    result = program(answer({"user": None}))
    assert result.code == 4 and result.requests == "1"
    assert "not found" in capsys.readouterr().err


def test_a_lookup_answer_of_an_unexpected_shape_exits_1(program, capsys):
    result = program(answer({"user": {"pk": "not-a-number", "username": "zuck"}}))
    assert result.code == 1
    assert "unexpected" in capsys.readouterr().err


def test_a_rejected_paging_cursor_exits_1_with_its_cause(program, capsys):
    stale = answer(text=json.dumps({"errors": [{"message": "execution error"}], "data": None}))
    result = program(tab(), stale, cursor=stored("2026-08-01T00:00:00Z"))
    assert result.code == 1 and len(result.sent) == 2 and len(result.items) == 6
    err = capsys.readouterr().err
    assert "invalid cursor" in err and "execution error" in err


def test_bad_arguments_exit_1_not_the_session_expired_code(program, capsys):
    assert scraper.main(["--mode", "user", "--output", "x"]) == 1
    assert "--ref" in capsys.readouterr().err


def test_an_empty_first_page_exits_4(program, capsys):
    data = tab_data()
    data["mediaData"]["edges"] = []
    result = program(tab(data), cursor=stored(TIMES[1]))
    assert result.code == 4 and result.cursors == []
    assert "empty response" in capsys.readouterr().err


def test_a_stale_query_exits_1_naming_it_for_a_re_harvest(program, capsys):
    stale = answer(text=json.dumps({"errors": [{"message": "execution error"}], "data": None}))
    result = program(stale, cursor=stored(TIMES[1]))
    assert result.code == 1 and len(result.sent) == 1
    err = capsys.readouterr().err
    assert TAB in err and "re-harvest" in err


def test_a_transport_error_exits_1(program, capsys):
    result = program(ConnectionError("connection reset"), cursor=stored(TIMES[1]))
    assert result.code == 1 and result.requests == "1"
    assert "ConnectionError: connection reset" in capsys.readouterr().err


@pytest.mark.parametrize("cursor", [
    "2026-09-17T22:27:44Z",  # Facebook's plain time: not this platform's cursor
    "{not json",
    json.dumps({"user_id": "abc", "newest": None}),
    json.dumps({"user_id": ZUCK_ID, "newest": "yesterday"}),
    json.dumps({"user_id": ZUCK_ID, "newest": "2026-09-17T22:27:44"}),
], ids=["plain time", "not json", "id not numeric", "time not ISO", "time without zone"])
def test_a_bad_cursor_exits_1_before_any_request(program, cursor, capsys):
    result = program(tab(), cursor=cursor)
    assert result.code == 1 and result.sent == [] and result.requests == "0"
    assert "cursor" in capsys.readouterr().err


# ---- the request budget -------------------------------------------------------------------

def test_no_budget_left_sends_nothing_and_keeps_the_cursor(program, capsys):
    result = program(tab(), cursor=stored(TIMES[1]), budget=0)
    assert result.code == 0 and result.sent == [] and result.requests == "0"
    assert result.cursors == []
    assert "observe-warning: zuck: read stopped early" in capsys.readouterr().err


def test_a_first_run_with_one_request_left_keeps_the_looked_up_id(program, capsys):
    result = program(HOVER, tab(), budget=1)
    assert result.code == 0 and [n for n, _ in result.sent] == [HOVERCARD] and result.requests == "1"
    # The next run starts from the id, still as a first run (no newest yet).
    assert result.cursors == [{"user_id": ZUCK_ID, "newest": None}]
    assert "observe-warning: zuck: read stopped early" in capsys.readouterr().err


def test_a_stored_id_with_no_newest_reads_as_a_first_run(program):
    result = program(tab(), cursor={"user_id": ZUCK_ID, "newest": None})
    assert result.code == 0 and [n for n, _ in result.sent] == [TAB] and len(result.items) == 6
    assert result.cursors == [stored(TIMES[0])]


def test_the_budget_stops_paging(program, capsys):
    result = program(tab(), tab(), cursor=stored("2026-08-01T00:00:00Z"), budget=1)
    assert result.code == 0 and len(result.sent) == 1 and len(result.items) == 6
    # Budget spent with a stored cursor: kept, the next run retries.
    assert result.cursors == []
    assert "observe-warning: zuck: read stopped early" in capsys.readouterr().err


def test_without_a_lease_the_default_budget_applies(program, monkeypatch):
    monkeypatch.setattr(scraper, "DEFAULT_BUDGET", 1)
    result = program(tab(), tab(), cursor=stored("2026-08-01T00:00:00Z"))
    assert len(result.sent) == 1 and result.requests == "1"


def test_requests_after_the_first_are_spaced(program, monkeypatch):
    slept = []
    monkeypatch.setattr(scraper, "REQUEST_DELAY_SECONDS", 2.0)
    monkeypatch.setattr(scraper.time, "sleep", slept.append)
    program(HOVER, tab())
    assert len(slept) == 1 and 1.4 <= slept[0] <= 3.0


def test_an_unwritable_requests_file_is_reported(program, monkeypatch, tmp_path, capsys):
    monkeypatch.setenv("OBSERVE_REQUESTS_FILE", str(tmp_path / "no-such-dir" / "requests"))
    result = program(tab(), cursor=stored(TIMES[1]))
    assert result.code == 0
    assert "cannot write requests used" in capsys.readouterr().err


# ---- the egress identity (the leased "account") ----------------------------------------

def test_the_leased_egress_file_is_read_and_a_direct_egress_reads_as_usual(program, tmp_path):
    egress = tmp_path / "egress-default.json"
    egress.write_text('{"egress": "direct"}')
    result = program(tab(), cursor=stored(TIMES[1]), credentials=egress)
    assert result.code == 0 and len(result.items) == 4


@pytest.mark.parametrize("content, message", [
    (None, "cannot read"),
    (b'{"egress": "http://user:pass@proxy:8080"}', 'egress must be "direct"'),
    (b"[]", "is not an egress description"),
], ids=["missing", "a proxy (not supported yet)", "not an object"])
def test_an_egress_file_it_cannot_use_exits_1_before_any_request(program, tmp_path, capsys, content, message):
    egress = tmp_path / "egress-default.json"
    if content is not None:
        egress.write_bytes(content)
    result = program(tab(), cursor=stored(TIMES[1]), credentials=egress)
    assert result.code == 1 and result.sent == [] and result.requests == "0"
    err = capsys.readouterr().err
    assert message in err and "user:pass" not in err


# ---- wiring ------------------------------------------------------------------------------

def test_the_job_runs_this_program_for_threads_user_sources_on_the_shared_egress():
    spec = job.scraper_for("threads_user")
    assert spec.command[-4:] == ("-m", "observe.ingest.scrapers.threads", "--mode", "user")
    assert spec.timeout_seconds <= 120
    # Every Threads source leases the one egress identity: one budget for the address.
    assert spec.needs_account and spec.account_pool == "threads"
