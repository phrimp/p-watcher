"""The ``facebook`` resolver (docs/specs/context-requests.md, slice C.3): a Facebook post's
comments, and Facebook posts by link, through the leased account (facebook-gql-scraper,
checked live 2026-11-12 at afe9492: comments about 4 requests a post, a post by link 4).

Logged out first (docs/specs/facebook-anonymous.md, slice F.4): the context job leases the
``facebook_anon`` egress identity, and the leased file decides the mode as for the page
scraper. Logged out, a refusal (``LoginRequiredError``, a rate limit, a login wall: see
``observe.ingest.scrapers.facebook_page``) exits 3 with an ``observe-warning:`` line naming
its kind, and the requests not done are deferred; the context job then runs them on a
``facebook_page`` account. A short comment list (about 20 logged out) is an answer, not a
refusal.

Run in resolve mode (the scraper contract with an input file of requests; see
``observe.ingest.resolvers``), with ``--credentials`` and the account's request budget like
the page scraper (``observe.ingest.scrapers.facebook_page``: the same session-state file,
request counter, delay and stops). Per target:

- ``{"post": ...}`` producing ``comments``: the post by its id, then its top-level comments,
  up to ``MAX_COMMENTS``, each a context item of kind ``comment`` (no author: commenters
  stay anonymous);
- ``{"url": ...}`` producing ``post``: a Facebook post link (``/posts/<pfbid or id>``,
  ``permalink.php`` / ``story.php?story_fbid=``, ``/groups/<g>/posts/<id>``), the post as a
  context item of kind ``post``; other Facebook links (videos, reels, profiles) are
  ``unsupported``.

Results: ``found``; ``none`` (no comments, or a post with no text); ``gone`` (Facebook says
the post doesn't exist); ``private`` (Facebook refuses it to the account); ``unsupported``
(other links, photo or video posts); ``failed`` (anything else the library raises: tried
again on a later run). The run stops when the budget is spent (exit 0,
``observe-warning:``), the session expired (exit 2), Facebook limits the account (exit 3) or
operation discovery runs out of script downloads (exit 1); the request in hand and the
later ones are deferred (``{"defer": id}`` lines: not tried, no attempt counted), and the job
runner reports the account as for a timeline read. A post's title isn't kept (it can be a
person's name).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, TextIO
from urllib.parse import parse_qs, urlsplit

import requests

from observe.ingest.egress import EgressError
from observe.ingest.refusals import warning
from observe.ingest.scrapers.facebook_page import (
    EXIT_ERROR,
    EXIT_OK,
    EXIT_RATE_LIMITED,
    EXIT_SESSION_EXPIRED,
    REQUEST_DELAY_SECONDS,
    BudgetSpent,
    RateLimited,
    RequestCounter,
    StaticDownloadLimit,
    _budget,
    _egress_of,
    _report_requests,
    _state_dir,
    _state_file_name,
    anonymous_state_file_name,
)

MAX_COMMENTS = 50


def _fail(message: str, code: int = EXIT_ERROR) -> int:
    print(f"facebook resolver: {message}", file=sys.stderr)
    return code
_PFBID = re.compile(r"^pfbid[0-9A-Za-z]+$")


class _Stop(Exception):
    """Ends the run: (exit code, message, and for a refusal the RateLimited saying which)."""

    def __init__(self, code: int, message: str, refusal: RateLimited | None = None) -> None:
        super().__init__(message)
        self.code = code
        self.refusal = refusal


def post_key(url: str) -> tuple[str, str] | None:
    """A Facebook post link as ("pfbid", value) or ("id", digits); None for other links."""
    parts = urlsplit(url)
    path = [p for p in parts.path.split("/") if p]
    query = parse_qs(parts.query)
    story = (query.get("story_fbid") or [None])[0]
    candidates = [story] if story else []
    if "posts" in path and path.index("posts") + 1 < len(path):
        candidates.append(path[path.index("posts") + 1])
    if "permalink" in path and path.index("permalink") + 1 < len(path):
        candidates.append(path[path.index("permalink") + 1])
    for value in candidates:
        if value and _PFBID.match(value):
            return "pfbid", value
        if value and value.isascii() and value.isdigit():
            return "id", value
    return None


def _iso(epoch: object) -> str | None:
    if isinstance(epoch, bool) or not isinstance(epoch, (int, float)):
        return None
    try:
        return datetime.fromtimestamp(epoch, tz=timezone.utc).isoformat()
    except (ValueError, OverflowError, OSError):
        return None


def _count(value: object) -> int | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value if value >= 0 else None
    if isinstance(value, str) and value.strip().isdigit():
        return int(value.strip())
    return None


def _comments(fgs: Any, ctx: Any, post_id: str) -> tuple[str, str, list[dict]]:
    post = fgs.Post.from_post_id(ctx, post_id)
    items = []
    for comment in post.get_comments():
        # The comment model's data, as the page scraper reads posts: its properties fetch
        # again when a field is empty. Never its author.
        data = getattr(comment, "_data", None) or {}
        text = data.get("text")
        if isinstance(text, str) and text.strip() and data.get("id"):
            items.append({
                "kind": "comment", "id": str(data["id"]), "text": text,
                "published_at": _iso(data.get("creation_time")), "reactions": _count(data.get("reaction_count")),
            })
        if len(items) >= MAX_COMMENTS:
            break
    if not items:
        return "none", "no comments with text", []
    return "found", "", items


def _post(fgs: Any, ctx: Any, url: str) -> tuple[str, str, list[dict]]:
    key = post_key(url)
    if key is None:
        return "unsupported", "not a Facebook post link (video, reel, profile…)", []
    kind, value = key
    post = fgs.Post.from_pfbid(ctx, value) if kind == "pfbid" else fgs.Post.from_post_id(ctx, value)
    text = post.text
    if not text or not text.strip():
        return "none", "the post has no text", []
    # No title: the library's title can be a person's name ("… added 2 new photos").
    return "found", "", [{
        "kind": "post", "id": str(post.id), "url": post.url, "text": text,
        "published_at": _iso(post.creation_time),
    }]


def _raise_stop(stop: Exception | None, cause: Exception | None = None) -> None:
    """Ends the run for a stop the request counter recorded (the budget, a limit, discovery
    running out); nothing when there is none."""
    if isinstance(stop, RateLimited):
        raise _Stop(EXIT_RATE_LIMITED, f"rate limited or blocked: {stop}", stop) from cause or stop
    if isinstance(stop, BudgetSpent):
        raise _Stop(EXIT_OK, f"request budget spent: {stop}") from cause or stop
    if isinstance(stop, StaticDownloadLimit):
        raise _Stop(EXIT_ERROR, f"operation discovery stopped: {stop}") from cause or stop


def _target(fgs: Any, ctx: Any, counter: RequestCounter, offer: dict) -> tuple[str, str, list[dict]]:
    """One target's (result, reason, items); raises _Stop to end the run."""
    outcome = _read_target(fgs, ctx, counter, offer)
    # The library can swallow a stop and just end (comments paging stops short): what it
    # gave is then partial, and the request waits for a later run instead.
    _raise_stop(counter.stopped)
    return outcome


def _read_target(fgs: Any, ctx: Any, counter: RequestCounter, offer: dict) -> tuple[str, str, list[dict]]:
    target = offer.get("target") or {}
    try:
        if offer.get("produces") == "comments" and "post" in target:
            return _comments(fgs, ctx, str(target["post"]["external_id"]))
        if offer.get("produces") == "post" and "url" in target:
            return _post(fgs, ctx, str(target["url"]))
        return "unsupported", "the facebook resolver reads posts' comments and post links", []
    except fgs.SessionExpiredError as exc:
        raise _Stop(EXIT_SESSION_EXPIRED, f"session expired: {exc}") from exc
    except (RateLimited, BudgetSpent, StaticDownloadLimit) as exc:
        _raise_stop(exc)
        raise  # not reached: _raise_stop raises for each of these
    except fgs.RateLimitExceededError as exc:
        # The library's own "Rate limit exceeded" (aee8650), when no code the counter knows.
        raise _Stop(EXIT_RATE_LIMITED, f"rate limited or blocked: {exc}",
                    RateLimited(str(exc), "rate_limit", f"library: {exc}")) from exc
    except fgs.LoginRequiredError as exc:
        # Logged out, "Unauthorized logged out query": an account may read it. Logged in, it
        # is the post's own restriction, as below.
        if not getattr(counter, "anonymous", False):
            return "private", f"{type(exc).__name__}: {exc}", []
        raise _Stop(EXIT_RATE_LIMITED, f"rate limited or blocked: {exc}",
                    RateLimited(str(exc), "login_required", f"library: {exc}")) from exc
    except fgs.FacebookNotFoundError as exc:
        return "gone", f"{type(exc).__name__}: {exc}", []
    except fgs.FacebookAccessException as exc:
        return "private", f"{type(exc).__name__}: {exc}", []
    except fgs.InvalidIdTypeError as exc:
        return "unsupported", f"a photo or video post: {exc}", []
    except (fgs.FacebookGqlScraperException, requests.exceptions.RequestException, LookupError, TypeError) as exc:
        # Operation discovery swallows our stops and raises LookupError: the stop is the
        # real reason.
        _raise_stop(counter.stopped, exc)
        return "failed", f"{type(exc).__name__}: {exc}", []


def resolve(fgs: Any, ctx: Any, counter: RequestCounter, requests_in: list[dict], out: TextIO) -> int:
    """Answers the requests in order into ``out``; the exit code. A request's lines are
    written when it is done; when the run stops (the budget, the session, a limit), the
    request in hand and the later ones are deferred: not tried, so no attempt counts.
    Logged out, a refusal prints an ``observe-warning:`` line naming its kind (as the page
    scraper does) and the deferred requests go to an account (the context job's fallback)."""
    for position, request in enumerate(requests_in):
        lines: list[dict] = []
        results = []
        try:
            for offer in request["targets"]:
                result, reason, items = _target(fgs, ctx, counter, offer)
                lines.extend({"item": item, "request": request["request"]} for item in items)
                results.append({"target": offer.get("target"), "result": result, "reason": reason})
        except _Stop as stop:
            for later in requests_in[position:]:
                out.write(json.dumps({"defer": later["request"], "reason": str(stop)}, ensure_ascii=False) + "\n")
            anonymous = getattr(counter, "anonymous", False)
            if stop.code == EXIT_OK and anonymous and position == 0:
                # Logged out, a budget spent before any request was answered is what the
                # library's retries of a refused request look like: an account reads instead.
                stop = _Stop(EXIT_RATE_LIMITED, str(stop),
                             RateLimited(str(stop), "budget_spent", f"{stop}, no request answered"))
            if stop.code == EXIT_OK:
                print(f"observe-warning: facebook resolver: {stop}; the remaining requests wait", file=sys.stderr)
                return EXIT_OK
            if stop.code == EXIT_RATE_LIMITED and anonymous:
                refusal = stop.refusal or RateLimited(str(stop))
                # A post that needs a login is that post's refusal, not the address's
                # (docs/specs/facebook-anonymous.md, decided 2026-11-28): the egress isn't cooled.
                kind = "post_login_required" if refusal.kind == "login_required" else refusal.kind
                print(warning("facebook resolver", kind, refusal.detail,
                              "the remaining requests wait for an account"), file=sys.stderr)
            return _fail(str(stop), stop.code)
        lines.append({"answer": request["request"], "targets": results})
        for line in lines:
            out.write(json.dumps(line, ensure_ascii=False) + "\n")
        out.flush()
    return EXIT_OK


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="observe-resolver-facebook")
    parser.add_argument("--resolve", required=True, type=Path, help="the requests (JSON lines)")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--credentials", type=Path, help="the leased account's cookie file")
    args = parser.parse_args(argv)
    if args.credentials is None:
        _report_requests(0)  # nothing sent
        return _fail("no --credentials: the facebook resolver needs a leased account")
    try:
        budget = _budget(os.environ.get("OBSERVE_REQUEST_BUDGET"))
        requests_in = [json.loads(line) for line in args.resolve.read_text(encoding="utf-8").splitlines() if line]
    except (ValueError, OSError) as exc:
        _report_requests(0)  # nothing sent
        return _fail(str(exc))
    try:
        egress = _egress_of(args.credentials)
    except EgressError as exc:
        _report_requests(0)  # read before anything is sent
        return _fail(str(exc))
    try:
        import facebook_gql_scraper as fgs

        state_dir = _state_dir()
        state_dir.mkdir(parents=True, exist_ok=True)
        if egress is not None:
            # Logged out (the facebook_anon pool's egress file): no cookies, the shared
            # anonymous state.
            ctx = fgs.FacebookContext(state_file=str(state_dir / anonymous_state_file_name(args.credentials)),
                                      quiet=True, debug=False)
        else:
            try:
                state_name = _state_file_name(args.credentials)
            except OSError as exc:
                _report_requests(0)  # read before anything is sent
                return _fail(f"cannot load cookies: {exc}")
            ctx = fgs.FacebookContext(cookies_file=str(args.credentials), state_file=str(state_dir / state_name),
                                      quiet=True, debug=False)
    except (FileNotFoundError, ValueError) as exc:  # missing or malformed cookie file
        _report_requests(0)
        return _fail(f"cannot load cookies: {exc}")
    except Exception as exc:
        # It may have sent requests no counter saw: report nothing, the job charges the
        # whole budget.
        return _fail(f"cannot set up the library: {type(exc).__name__}: {exc}")
    counter = RequestCounter(ctx.session, budget, REQUEST_DELAY_SECONDS, anonymous=egress is not None)
    try:
        with args.output.open("w", encoding="utf-8") as out:
            return resolve(fgs, ctx, counter, requests_in, out)
    except Exception as exc:
        return _fail(f"unexpected error: {type(exc).__name__}: {exc}")
    finally:
        _report_requests(counter.used)


if __name__ == "__main__":
    sys.exit(main())
