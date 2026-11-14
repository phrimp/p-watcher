"""Stand-ins for threads.com in the Threads scraper tests: a curl session answering from a list,
and answers built from upstream's recorded profile tab (corpus/threads/upstream-190edf73f5, @zuck).
Search and feed answers are synthetic: the tab's threads in the search and feed containers' shapes
(the vendored parser reads each container, parsers.edge_thread), since upstream's recordings of
search and the feed hold private people's posts and are not in the committed corpus.
"""

from __future__ import annotations

import copy
import json
from types import SimpleNamespace

from observe import corpus


def tab_data() -> dict:
    path = corpus.committed().fixture("threads-upstream-tab_posts").path
    return json.loads(path.read_text("utf-8"))


def answer(data=None, status=200, text=None):
    return SimpleNamespace(status_code=status, text=text if text is not None else json.dumps({"data": data}), url="")


def tab_nodes(topics: dict[int, tuple[str, str | None]] | None = None) -> list[dict]:
    """The tab's 6 thread nodes ({id, thread_items}); ``topics`` puts a topic tag (name, id) on
    the root post of the threads at those positions."""
    nodes = [copy.deepcopy(edge["node"]) for edge in tab_data()["mediaData"]["edges"]]
    for position, (name, tag_id) in (topics or {}).items():
        post = nodes[position]["thread_items"][0]["post"]
        post["text_post_app_info"]["tag_header"] = {"display_name": name, "id": tag_id}
    return nodes


def search(nodes: list[dict]):
    return answer({"searchResults": {"edges": [{"node": {"thread": node}} for node in nodes]}})


def feed(nodes: list[dict], next_cursor: str | None = None):
    info = {"has_next_page": next_cursor is not None, "end_cursor": next_cursor}
    return answer({"feedData": {"edges": [{"text_post_app_thread": node} for node in nodes], "page_info": info}})


STALE = answer(text=json.dumps({"errors": [{"message": "execution error"}], "data": None}))
BLOCKED = answer(status=429, text="{}")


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
        raise AssertionError(f"the scraper fetches no pages ({url})")

    def close(self):
        pass
