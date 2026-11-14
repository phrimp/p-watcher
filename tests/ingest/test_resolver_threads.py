"""The ``threads`` resolver (docs/research/threads-integration.md, T.6): a Threads post by its link,
in resolve mode, at the boundary with threads.com. The vendored curl session is replaced by a
stand-in (threads_answers) answering with upstream's recorded posts of public accounts; requests go
through the real transport and request hook. Checked: the resolve-mode contract (answers, items,
defers, exit code, requests file) and that no author comes in.
"""

from __future__ import annotations

import json
from types import SimpleNamespace

import pytest

from observe import corpus
from observe.ingest.resolvers import RESOLVERS
from observe.ingest.resolvers import threads as resolver
from observe.ingest.scrapers import threads as scraper
from observe.ingest.vendor.threads_scraper.threads import fetch

from threads_answers import BLOCKED, STALE, Threads, answer

TARGET_QUERY = "BarcelonaPostPageTargetQuery"
ZUCK_POST = "https://www.threads.com/@zuck/post/DdZ7sQvkTFn"


def recorded(name: str):
    path = corpus.committed().fixture(f"threads-upstream-{name}").path
    return answer(json.loads(path.read_text("utf-8")))


def request(n: int, *targets) -> dict:
    return {"request": n, "source_id": "fb.tintucvtv24", "external_id": f"p{n}",
            "url": f"https://www.facebook.com/tintucvtv24/posts/{n}", "targets": list(targets)}


def link(url: str, produces: str = "post") -> dict:
    return {"target": {"url": url}, "produces": produces}


@pytest.fixture
def run(tmp_path, monkeypatch):
    requests_file = tmp_path / "requests"
    monkeypatch.setenv("OBSERVE_REQUESTS_FILE", str(requests_file))
    monkeypatch.setattr(scraper, "REQUEST_DELAY_SECONDS", 0)
    egress = tmp_path / "egress.json"
    egress.write_text('{"egress": "direct"}')

    def resolve(requests_in, *answers, budget=10, credentials=egress):
        session = Threads(answers)
        monkeypatch.setattr(fetch, "_session", lambda: session)
        monkeypatch.setenv("OBSERVE_REQUEST_BUDGET", str(budget))
        source = tmp_path / "in.jsonl"
        source.write_text("".join(json.dumps(r) + "\n" for r in requests_in))
        output = tmp_path / "out.jsonl"
        argv = ["--resolve", str(source), "--output", str(output)]
        if credentials is not None:
            argv += ["--credentials", str(credentials)]
        code = resolver.main(argv)
        lines = [json.loads(l) for l in output.read_text("utf-8").splitlines()] if output.exists() else []
        return SimpleNamespace(
            code=code, lines=lines, sent=session.sent,
            items=[l for l in lines if "item" in l],
            answers={l["answer"]: [(t["result"], t["reason"]) for t in l["targets"]] for l in lines if "answer" in l},
            defers=[l["defer"] for l in lines if "defer" in l],
            requests=requests_file.read_text().strip() if requests_file.exists() else None,
        )

    yield resolve
    assert fetch.before_request is scraper._NO_HOOK  # the hook is the run's only


def test_a_threads_post_link_becomes_a_post_context_without_its_author(run):
    result = run([request(1, link(ZUCK_POST))], recorded("post_text"))

    assert result.code == 0 and result.requests == "1"
    assert result.sent == [(TARGET_QUERY, {**result.sent[0][1], "postID": "3988481471392330087"})]
    assert result.answers == {1: [("found", "")]}
    [line] = result.items
    item = line["item"]
    assert line["request"] == 1
    assert item["kind"] == "post" and item["id"] == "3988481471392330087"
    assert item["url"] == "https://www.threads.com/t/DdZ7sQvkTFn"
    assert item["text"].startswith("Muse for Mac is out today!")
    assert item["published_at"] == "2026-09-17T22:27:44Z" and item["reactions"] == 1728
    assert "zuck" not in json.dumps(item)


@pytest.mark.parametrize("url", ["https://www.threads.net/@zuck/post/DdZ7sQvkTFn", "https://www.threads.com/t/DdZ7sQvkTFn"])
def test_every_form_of_post_link_is_read(run, url):
    result = run([request(1, link(url))], recorded("post_text"))
    assert result.answers == {1: [("found", "")]}


def test_a_repost_reads_as_the_reposted_text(run):
    result = run([request(1, link("https://www.threads.com/t/DbIZy8HFIBT"))], recorded("post_repost"))
    assert result.items[0]["item"]["text"].startswith("We believe the future will have fewer barriers")


def test_a_link_that_isnt_a_post_is_unsupported_without_a_request(run):
    result = run([request(1, link("https://www.threads.com/@zuck"), link(ZUCK_POST, "comments"))])
    assert result.sent == []
    assert [r for r, _ in result.answers[1]] == ["unsupported", "unsupported"]


def test_a_post_that_no_longer_exists_is_gone(run):
    result = run([request(1, link(ZUCK_POST))], recorded("post_missing"))
    assert result.answers == {1: [("gone", result.answers[1][0][1])]} and "not found" in result.answers[1][0][1]


def test_a_failed_read_fails_its_target_and_the_next_request_goes_on(run):
    result = run([request(1, link(ZUCK_POST)), request(2, link(ZUCK_POST))],
                 answer(status=500, text="oops"), recorded("post_text"))
    assert result.code == 0
    assert result.answers[1][0][0] == "failed" and result.answers[2] == [("found", "")]


def test_a_block_stops_the_run_with_exit_3_and_defers_the_rest(run):
    result = run([request(1, link(ZUCK_POST)), request(2, link(ZUCK_POST))], BLOCKED)
    assert result.code == 3 and result.requests == "1"
    assert result.defers == [1, 2] and result.answers == {}


def test_a_stale_query_fails_the_target_so_its_attempts_run_out_and_warns(run, capsys):
    # Not a stop: a stop defers (no attempt counted), so the same batch would come back every
    # run; and exit 1 would count against the egress every Threads source shares.
    result = run([request(1, link(ZUCK_POST)), request(2, link(ZUCK_POST))], STALE, STALE)
    assert result.code == 0 and result.defers == []
    assert [r for r, _ in result.answers[1]] == ["failed"] and [r for r, _ in result.answers[2]] == ["failed"]
    assert "observe-warning: threads resolver:" in capsys.readouterr().err


def test_an_answer_of_an_unexpected_shape_fails_its_target_and_the_run_goes_on(run, monkeypatch):
    from observe.ingest.vendor.threads_scraper.threads import posts

    real = posts.get_details
    calls = []

    def odd(post_id):
        calls.append(post_id)
        if len(calls) == 1:
            return {"id": post_id, "type": "text", "text": "hello"}  # no code: a changed upstream shape
        return real(post_id)

    monkeypatch.setattr(posts, "get_details", odd)
    result = run([request(1, link(ZUCK_POST)), request(2, link(ZUCK_POST))], recorded("post_text"))
    assert result.code == 0
    assert result.answers[1][0][0] == "failed" and result.answers[2] == [("found", "")]


def test_a_spent_budget_defers_what_is_left_and_is_not_a_failure(run, capsys):
    result = run([request(1, link(ZUCK_POST)), request(2, link(ZUCK_POST))], recorded("post_text"), budget=1)
    assert result.code == 0 and result.answers == {1: [("found", "")]} and result.defers == [2]
    assert "observe-warning: threads resolver:" in capsys.readouterr().err


def test_without_an_egress_or_with_a_bad_one_nothing_is_sent(run, tmp_path):
    assert run([request(1, link(ZUCK_POST))], credentials=None).code == 1
    bad = tmp_path / "bad.json"
    bad.write_text('{"egress": "http://user:pass@proxy:1"}')
    result = run([request(1, link(ZUCK_POST))], credentials=bad)
    assert result.code == 1 and result.sent == [] and result.requests == "0"


def test_the_catalog_declares_threads_post_links_on_the_egress_pool():
    declared = RESOLVERS["threads"].catalog_row(enabled=True)
    assert declared["produces"] == ["post"] and declared["account_platform"] == "threads"
    [accept] = declared["accepts"]
    assert set(accept["url"]["hosts"]) == {"www.threads.com", "threads.com", "threads.net", "*.threads.net"}
