"""The ``threads`` resolver (docs/research/threads-integration.md, T.6): a Threads post by its link,
read logged out through the vendored scraper, one GraphQL request a post. Outlets link their own
Threads posts from their Facebook posts and articles, and a discovered post can link another.

Run in resolve mode (the scraper contract with an input file of requests; see
``observe.ingest.resolvers``), with ``--credentials`` naming the leased egress identity's file
(``observe.ingest.egress``) and its request budget, through the Threads scraper's request
counter (``observe.ingest.scrapers.threads``: the same hook, delay and budget). Per target:

- ``{"url": ...}`` producing ``post``: a Threads post link (``/@user/post/<code>``,
  ``/t/<code>``, threads.net too), the post as a context item of kind ``post``. A repost reads
  as the reposted post's text. The item names no one: its link is the ``/t/<code>`` form.
- anything else (profile or tag links, a post's replies) is ``unsupported``: replies wait for
  the trial's evidence that they say where things are (B.8).

Results: ``found``; ``none`` (a post with no text); ``gone`` (no such post); ``unsupported``;
``failed`` (another upstream or transport error: tried again on a later run). The run stops
when the budget is spent (exit 0, ``observe-warning:``) or Threads blocks the address (exit 3:
the egress identity cools, pausing every Threads job); the request in hand and the later ones
are deferred (not tried, no attempt counted). A stale query fails each target with a warning
(re-harvest the doc_ids), so the requests run out of attempts rather than coming back forever.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path
from typing import TextIO

from observe.ingest.egress import load_egress
from observe.ingest.scrapers.threads import (
    EXIT_ERROR,
    EXIT_OK,
    EXIT_RATE_LIMITED,
    REQUEST_DELAY_SECONDS,
    _NO_HOOK,
    BudgetSpent,
    RequestCounter,
    _budget,
    _report_requests,
)
from observe.ingest.vendor.threads_scraper.threads import fetch, posts, refs


def _fail(message: str, code: int = EXIT_ERROR) -> int:
    print(f"threads resolver: {message}", file=sys.stderr)
    return code


class _Stop(Exception):
    """Ends the run: (exit code, message)."""

    def __init__(self, code: int, message: str) -> None:
        super().__init__(message)
        self.code = code


def _post(url: str) -> tuple[str, str, list[dict]]:
    try:
        post_id = refs.resolve_post(url)
    except ValueError as exc:
        return "unsupported", f"not a Threads post link: {exc}", []
    post = posts.get_details(post_id)
    reposted = post.get("reposted_post") if post.get("type") == "repost" else None
    text = (reposted or post).get("text")
    if not text or not text.strip():
        return "none", "the post has no text", []
    return "found", "", [{
        "kind": "post", "id": post["id"], "url": f"https://www.threads.com/t/{post['code']}", "text": text,
        "published_at": post.get("published_at"), "reactions": (post.get("stats") or {}).get("like_count"),
    }]


def _target(offer: dict) -> tuple[str, str, list[dict]]:
    """One target's (result, reason, items); raises _Stop to end the run."""
    target = offer.get("target") or {}
    if offer.get("produces") != "post" or "url" not in target:
        return "unsupported", "the threads resolver reads Threads post links (replies not yet)", []
    try:
        return _post(str(target["url"]))
    except BudgetSpent as exc:
        raise _Stop(EXIT_OK, f"request budget spent: {exc}") from exc
    except fetch.ThreadsBlocked as exc:
        raise _Stop(EXIT_RATE_LIMITED, f"blocked: {exc}") from exc
    except fetch.ThreadsExecutionError as exc:
        # Every post would fail the same way, but not a stop: a stop defers (no attempt
        # counted), so the batch would come back every run, and exit 1 would count against
        # the egress every Threads source shares. Failed targets run out of attempts instead.
        print(f"observe-warning: threads resolver: {exc}: a stale query? re-harvest the doc_ids in the"
              " vendored queries.py (VENDORED.md)", file=sys.stderr)
        return "failed", f"stale query: {exc}", []
    except fetch.ThreadsNotFound as exc:
        return "gone", f"{type(exc).__name__}: {exc}", []
    except (fetch.ThreadsBadRequest, fetch.ThreadsUpstreamError) as exc:
        return "failed", f"{type(exc).__name__}: {exc}", []
    except (LookupError, TypeError, AttributeError) as exc:
        # An answer of a shape the parser or this code didn't expect: this target fails (and is
        # retried), the run goes on.
        return "failed", f"unexpected answer: {type(exc).__name__}: {exc}", []


def resolve(requests_in: list[dict], out: TextIO) -> int:
    """Answers the requests in order into ``out``; the exit code. A request's lines are written
    when it is done; when the run stops, the request in hand and the later ones are deferred."""
    for position, request in enumerate(requests_in):
        lines: list[dict] = []
        results = []
        try:
            for offer in request["targets"]:
                result, reason, items = _target(offer)
                lines.extend({"item": item, "request": request["request"]} for item in items)
                results.append({"target": offer.get("target"), "result": result, "reason": reason})
        except _Stop as stop:
            for later in requests_in[position:]:
                out.write(json.dumps({"defer": later["request"], "reason": str(stop)}, ensure_ascii=False) + "\n")
            if stop.code == EXIT_OK:
                print(f"observe-warning: threads resolver: {stop}; the remaining requests wait", file=sys.stderr)
                return EXIT_OK
            return _fail(str(stop), stop.code)
        lines.append({"answer": request["request"], "targets": results})
        for line in lines:
            out.write(json.dumps(line, ensure_ascii=False) + "\n")
        out.flush()
    return EXIT_OK


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="observe-resolver-threads")
    parser.add_argument("--resolve", required=True, type=Path, help="the requests (JSON lines)")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--credentials", type=Path, help="the leased egress identity's file")
    args = parser.parse_args(argv)
    counter = RequestCounter(0, 0)  # until the budget is known: nothing can be sent
    try:
        if args.credentials is None:
            return _fail("no --credentials: the threads resolver needs the leased egress identity")
        try:
            load_egress(args.credentials)  # "direct": the vendored session's default, nothing to set
            budget = _budget(os.environ.get("OBSERVE_REQUEST_BUDGET"))
            requests_in = [json.loads(line) for line in args.resolve.read_text(encoding="utf-8").splitlines() if line]
        except (ValueError, OSError) as exc:
            return _fail(str(exc))
        counter = RequestCounter(budget, REQUEST_DELAY_SECONDS)
        fetch.before_request = counter
        try:
            with args.output.open("w", encoding="utf-8") as out:
                return resolve(requests_in, out)
        except Exception as exc:
            return _fail(f"unexpected error: {type(exc).__name__}: {exc}")
    finally:
        fetch.before_request = _NO_HOOK
        _report_requests(counter.used)


if __name__ == "__main__":
    sys.exit(main())
