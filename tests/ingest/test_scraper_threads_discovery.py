"""The threads scraper's discovery modes (docs/specs/threads.md), at the boundary with threads.com:
``search`` (a source's list of queries) and ``trending`` (the country's feed, the topic tags
trending in it and the always-search tags). The vendored curl session is replaced by a stand-in
(threads_answers); requests go through the real transport and hook. Checked: the contract (exit
code, output lines, cursor, requests file) and what the items carry (no author, provenance).
"""

from __future__ import annotations

import json
from types import SimpleNamespace

import pytest

from observe.ingest import job
from observe.ingest.scrapers import threads as scraper
from observe.ingest.vendor.threads_scraper.threads import fetch

from threads_answers import BLOCKED, STALE, Threads, feed, search, tab_nodes

SEARCH = "BarcelonaSearchResultsRefetchableQuery"
# The feed's first page is read with the pagination query and no cursor: the container query
# answers "execution error" since 2026-11-14 (docs/research/threads-integration.md, "Trial").
FEED = FEED_PAGE = "BarcelonaLoggedOutFeedPaginationQuery"


@pytest.fixture
def program(tmp_path, monkeypatch):
    requests_file = tmp_path / "requests"
    monkeypatch.setenv("OBSERVE_REQUESTS_FILE", str(requests_file))
    monkeypatch.delenv("OBSERVE_REQUEST_BUDGET", raising=False)
    monkeypatch.delenv("OBSERVE_THREADS_RECORD_DIR", raising=False)
    monkeypatch.setattr(scraper, "REQUEST_DELAY_SECONDS", 0)

    def run(*answers, mode, refs, cursor=None, budget=10, options=None):
        session = Threads(answers)
        monkeypatch.setattr(fetch, "_session", lambda: session)
        monkeypatch.setenv("OBSERVE_REQUEST_BUDGET", str(budget))
        output = tmp_path / "out.jsonl"
        argv = ["--mode", mode, "--output", str(output)]
        for ref in refs:
            argv += ["--ref", ref]
        if cursor is not None:
            argv += ["--cursor", json.dumps(cursor)]
        if options is not None:
            argv += ["--options", json.dumps(options)]
        code = scraper.main(argv)
        lines = [json.loads(l) for l in output.read_text("utf-8").splitlines()] if output.exists() else []
        return SimpleNamespace(
            code=code,
            items=[l["item"] for l in lines if "item" in l],
            cursors=[json.loads(l["cursor"]) for l in lines if "cursor" in l],
            requests=requests_file.read_text().strip() if requests_file.exists() else None,
            sent=session.sent,
        )

    return run


def queries(sent):
    """What each search request asked: (surface, query, recent)."""
    return [(v["search_surface"], v["query"], v["recent"]) for name, v in sent if name == SEARCH]


# ---- search ---------------------------------------------------------------------------------

def test_each_query_is_one_request_and_every_thread_is_written_with_its_query(program):
    nodes = tab_nodes()
    result = program(search(nodes[:2]), search(nodes[2:4]), search([]), mode="search",
                     refs=["recent:kẹt xe", "top:TP.HCM", "tag:saigon"])

    assert result.code == 0 and result.requests == "3"
    assert queries(result.sent) == [("default", "kẹt xe", 1), ("default", "TP.HCM", 0), ("tags", "saigon", 0)]
    assert [i["found_by"] for i in result.items] == [
        {"query": "recent:kẹt xe"}, {"query": "recent:kẹt xe"}, {"query": "top:TP.HCM"}, {"query": "top:TP.HCM"},
    ]
    assert result.cursors == [{"next": 0}]  # every query read: the next run starts from the top


def test_discovered_threads_keep_no_author_anywhere(program):
    result = program(search(tab_nodes()), mode="search", refs=["recent:muse"])
    text = json.dumps(result.items)
    assert "zuck" not in text and "author" not in text
    assert result.items[0]["posts"][0]["link"] == "https://www.threads.com/t/DdZ7sQvkTFn"


def test_a_thread_found_by_two_queries_is_written_once(program):
    nodes = tab_nodes()
    result = program(search(nodes[:3]), search(nodes[2:5]), mode="search", refs=["recent:a", "recent:b"])
    assert [i["id"] for i in result.items] == [n["id"] for n in nodes[:5]]
    assert result.items[2]["found_by"] == {"query": "recent:a"}  # the first query that found it


def test_a_budget_smaller_than_the_list_reads_on_where_the_last_run_stopped(program, capsys):
    refs = ["recent:a", "recent:b", "recent:c", "recent:d"]
    first = program(search([]), search([]), mode="search", refs=refs, budget=2)
    assert queries(first.sent) == [("default", "a", 1), ("default", "b", 1)]
    assert first.code == 0 and first.cursors == [{"next": 2}]
    assert "observe-warning: threads search: request budget of 2 spent; not read this run: recent:c, recent:d" in capsys.readouterr().err

    second = program(search([]), search([]), mode="search", refs=refs, budget=2, cursor={"next": 2})
    assert queries(second.sent) == [("default", "c", 1), ("default", "d", 1)]
    assert second.cursors == [{"next": 0}]


def test_a_position_beyond_a_shortened_list_starts_again_from_the_top(program):
    result = program(search([]), mode="search", refs=["recent:a"], cursor={"next": 5})
    assert queries(result.sent) == [("default", "a", 1)]


def test_an_empty_search_is_a_normal_run(program):
    result = program(search([]), mode="search", refs=["recent:không ai viết"])
    assert result.code == 0 and result.items == []


def test_a_block_mid_list_exits_3_and_keeps_what_was_read(program):
    nodes = tab_nodes()
    result = program(search(nodes[:2]), BLOCKED, search(nodes[2:]), mode="search",
                     refs=["recent:a", "recent:b", "recent:c"])
    assert result.code == 3 and len(result.sent) == 2 and result.requests == "2"
    assert len(result.items) == 2 and result.cursors == []


def test_a_stale_query_exits_1_naming_it_and_the_next_run_moves_past_it(program, capsys):
    result = program(search(tab_nodes()[:1]), STALE, mode="search", refs=["recent:a", "tag:saigon", "recent:c"])
    assert result.code == 1 and len(result.items) == 1
    err = capsys.readouterr().err
    assert "tag:saigon" in err and "re-harvest" in err
    # One failing query must not starve the ones after it.
    assert result.cursors == [{"next": 2}]


@pytest.mark.parametrize("cursor", [{"next": -1}, {"next": "1"}, {"user_id": "1"}])
def test_a_bad_rotation_cursor_exits_1_before_any_request(program, cursor):
    result = program(search([]), mode="search", refs=["recent:a"], cursor=cursor)
    assert result.code == 1 and result.sent == []


# ---- trending -------------------------------------------------------------------------------

def topics():
    # Six feed threads: "Saigon" on three, "Bóng đá" on two, "Mưa" on one.
    return tab_nodes({0: ("Saigon", "11"), 1: ("Bóng đá", "22"), 2: ("Saigon", "11"),
                      3: ("Saigon", "11"), 4: ("Bóng đá", "22"), 5: ("Mưa", "33")})


def test_trending_reads_the_feed_then_searches_its_most_common_topic_tags(program, capsys):
    nodes = tab_nodes()
    result = program(feed(topics()), search(nodes[:1]), search(nodes[1:2]), mode="trending", refs=["VN"],
                     options={"trending_tags": 2})

    assert result.code == 0 and result.requests == "3"
    assert result.sent[0][0] == FEED and result.sent[0][1]["specified_country"] == "VN"
    assert result.sent[0][1]["after"] is None
    assert [(s, q) for s, q, _ in queries(result.sent)] == [("tags", "Saigon"), ("tags", "Bóng đá")]
    assert [v["tagID"] for name, v in result.sent if name == SEARCH] == ["11", "22"]
    # The feed's six threads, then nothing new from the tags (the same threads).
    assert [i["found_by"] for i in result.items] == [{"query": "feed:VN"}] * 6
    err = capsys.readouterr().err
    assert "trending in VN: Saigon (3), Bóng đá (2), Mưa (1)" in err


def test_always_tags_come_first_and_a_trending_tag_already_among_them_doesnt_use_a_slot(program):
    result = program(feed(topics()), search([]), search([]), search([]), search([]), mode="trending", refs=["VN"],
                     options={"always_tags": ["tphcm", "saigon"], "trending_tags": 2})
    # Saigon is the top topic but already searched: the 2 trending slots go to the next two.
    assert [q for _, q, _ in queries(result.sent)] == ["tphcm", "saigon", "Bóng đá", "Mưa"]


def test_threads_a_tag_finds_carry_the_tag_and_why_it_was_searched(program):
    feed_nodes = tab_nodes()[:2]
    result = program(feed(feed_nodes), search(tab_nodes()[2:3]), mode="trending", refs=["VN"],
                     options={"always_tags": ["tphcm"], "trending_tags": 0})
    assert result.items[-1]["found_by"] == {"query": "tag:tphcm", "why": "always"}


def test_the_feed_reads_a_second_page_only_when_the_first_has_too_few_topics_and_after_the_tags(program):
    few = tab_nodes({0: ("Saigon", "11")})
    result = program(feed(few, next_cursor="abc"), search([]), search([]),
                     feed(tab_nodes({1: ("Mưa", "33")}), None), search([]),
                     mode="trending", refs=["VN"], options={"always_tags": ["tphcm"], "trending_tags": 2})
    # The city's tags and the first page's topic before the second page: a short budget keeps them.
    assert [name for name, _ in result.sent] == [FEED, SEARCH, SEARCH, FEED_PAGE, SEARCH]
    assert result.sent[3][1]["after"] == "abc"
    assert [q for _, q, _ in queries(result.sent)] == ["tphcm", "Saigon", "Mưa"]


def test_a_budget_spent_on_the_feed_names_what_wasnt_read(program, capsys):
    result = program(feed(tab_nodes()), mode="trending", refs=["VN"], budget=1,
                     options={"always_tags": ["tphcm"], "trending_tags": 1})
    assert result.code == 0 and len(result.items) == 6
    assert "not searched this run: tag:tphcm" in capsys.readouterr().err


def test_always_tags_rotate_when_the_budget_is_short(program):
    tags = ["a", "b", "c"]
    result = program(feed(tab_nodes()), search([]), mode="trending", refs=["VN"], budget=2,
                     options={"always_tags": tags, "trending_tags": 0})
    assert [q for _, q, _ in queries(result.sent)] == ["a"] and result.cursors == [{"next": 1}]
    again = program(feed(tab_nodes()), search([]), mode="trending", refs=["VN"], budget=2, cursor={"next": 1},
                    options={"always_tags": tags, "trending_tags": 0})
    assert [q for _, q, _ in queries(again.sent)] == ["b"]


def test_an_empty_feed_exits_4(program, capsys):
    result = program(feed([]), mode="trending", refs=["VN"])
    assert result.code == 4 and "empty response" in capsys.readouterr().err


def test_a_block_on_the_feed_exits_3_after_one_request(program):
    result = program(BLOCKED, mode="trending", refs=["VN"])
    assert result.code == 3 and result.requests == "1" and result.items == []


# ---- recording (the trial) ----------------------------------------------------------------

def test_with_a_record_folder_every_answer_is_saved_beside_the_run(program, tmp_path, monkeypatch):
    folder = tmp_path / "recorded"
    monkeypatch.setenv("OBSERVE_THREADS_RECORD_DIR", str(folder))
    nodes = tab_nodes()
    program(search(nodes[:2]), search([]), mode="search", refs=["recent:a", "tag:b"])
    saved = sorted(folder.rglob("*.json"))
    assert len(saved) == 2
    first = json.loads(saved[0].read_text("utf-8"))
    assert first["query"] == SEARCH and first["variables"]["query"] == "a"
    assert len(first["data"]["searchResults"]["edges"]) == 2


# ---- wiring ---------------------------------------------------------------------------------

@pytest.mark.parametrize("platform, mode", [("threads_search", "search"), ("threads_trending", "trending")])
def test_the_job_runs_the_discovery_modes_on_the_shared_egress(platform, mode):
    spec = job.scraper_for(platform)
    assert spec.command[-2:] == ("--mode", mode)
    assert spec.needs_account and spec.account_pool == "threads"
