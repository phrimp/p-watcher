"""facebook_page scraper program: read a page's timeline with a leased Facebook account.

``python -m observe.ingest.scrapers.facebook_page --ref USERNAME --output PATH
--credentials COOKIES.json [--cursor CURSOR]``

Uses facebook-gql-scraper (pinned, reviewed commit; see pyproject.toml) the way the
prototype's timeline probe did: ``Profile.from_username(ctx, ref).get_posts()``, with
``debug=False`` (the library's debug dump writes the session cookies to disk) and
``quiet=True``. The library keeps doc ids and the fb_dtsg token in a state file; it lives
next to the cookie file (``<cookies stem>.state.json``), inside the secrets folder.

Reading: newest post first, at most ``MAX_POSTS`` per run. Each post is written to the
output file (and flushed) as soon as it is read, as a facebook_page raw item
(``observe.ingest.platforms.facebook_page``).

Cursor: the newest ``creation_time`` read so far, as UTC ISO text
(``2026-11-04T07:00:51Z``). With a cursor, reading stops after ``OLD_IN_A_ROW`` posts in a
row older than the cursor minus ``OVERLAP`` (pinned posts and out-of-order timelines
make a single old post no reason to stop); posts in the overlap are read again so
their engagement counts are updated in place. The cursor line is written only when the
read reached the overlap point or the end of the timeline. A read stopped early (by the
post limit or the request budget) keeps the stored cursor, since older posts are still
unread, and says so in an ``observe-warning:`` stderr line, which the job prints.

Requests: every HTTP request the library sends is counted (redirect hops included) and
the count is written to ``$OBSERVE_REQUESTS_FILE`` whatever the outcome; if the program
fails while setting up the library, the count is unknown and nothing is written. No
request is sent past ``$OBSERVE_REQUEST_BUDGET`` (default ``DEFAULT_BUDGET``): reading stops
there. Requests are spaced by a jittered delay.

Exit codes (scraper contract):
- 0: posts were read, or the read finished with none (a read stopped early exits 0 only
  if it read at least one post);
- 2: the session expired (``SessionExpiredError``): the account is marked dead;
- 3: rate limited or blocked: HTTP 429, a GraphQL rate-limit/block error, or a
  redirect to a checkpoint page;
- 4: the page was not found (``ProfileNotFoundError``);
- 1: any other library error, HTTP/network error, bad cookie file, or local error.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import re
import sys
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

import requests

from observe.ingest.platforms.facebook_page import raw_item

EXIT_OK, EXIT_ERROR, EXIT_SESSION_EXPIRED, EXIT_RATE_LIMITED, EXIT_SOURCE_UNAVAILABLE = 0, 1, 2, 3, 4

MAX_POSTS = 30
OVERLAP = timedelta(hours=6)
OLD_IN_A_ROW = 3
DEFAULT_BUDGET = 20
REQUEST_DELAY_SECONDS = 2.0

# GraphQL error codes Facebook uses for "rate limit exceeded" and "temporarily blocked".
_BLOCKED_CODES = re.compile(r'"code"\s*:\s*(1675004|368)\b')


class RateLimited(RuntimeError):
    """Facebook answered with a rate-limit or block response."""


class BudgetSpent(RuntimeError):
    """The next request would go past the account's request budget."""


class RequestCounter:
    """Wraps a requests.Session's ``send``: counts, spaces and checks every request."""

    def __init__(self, session: requests.Session, budget: int, delay: float) -> None:
        self.used = 0
        self._budget = budget
        self._delay = delay
        self._send = session.send
        session.send = self.send  # Session.request and redirects both go through send()

    def send(self, request, **kwargs):
        if self.used >= self._budget:
            raise BudgetSpent(f"request budget of {self._budget} spent")
        if self.used and self._delay:
            # Jitter so requests don't arrive on a fixed beat.
            time.sleep(self._delay * random.uniform(0.7, 1.5))
        self.used += 1
        response = self._send(request, **kwargs)
        if response.status_code == 429:
            raise RateLimited(f"HTTP 429 from {response.url}")
        if "/checkpoint/" in (response.headers.get("location") or "") or "/checkpoint/" in response.url:
            raise RateLimited(f"account sent to a checkpoint ({response.url})")
        if "/api/graphql/" in response.url and _BLOCKED_CODES.search(response.text):
            raise RateLimited(f"GraphQL rate-limit or block error from {response.url}")
        return response


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="observe-scraper-facebook-page")
    parser.add_argument("--ref", required=True, help="the page's Facebook username")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--cursor", help="newest creation time already read (UTC ISO)")
    parser.add_argument("--credentials", type=Path, help="the leased account's cookie file")
    args = parser.parse_args(argv)

    if args.credentials is None:
        return _fail("no --credentials: facebook_page sources need a leased account")
    try:
        since = _cursor_time(args.cursor)
        budget = _budget(os.environ.get("OBSERVE_REQUEST_BUDGET"))
    except ValueError as exc:
        return _fail(str(exc))

    credentials = args.credentials
    try:
        import facebook_gql_scraper as fgs

        ctx = fgs.FacebookContext(
            cookies_file=str(credentials),
            state_file=str(credentials.with_name(credentials.stem + ".state.json")),
            quiet=True,
            debug=False,
        )
    except (FileNotFoundError, ValueError) as exc:  # missing or malformed cookie file
        _report_requests(0)  # read before anything is sent
        return _fail(f"cannot load cookies: {exc}")
    except Exception as exc:
        # It may have sent requests no counter saw: report nothing, the job charges the
        # whole budget.
        return _fail(f"{args.ref}: cannot set up the library: {type(exc).__name__}: {exc}")

    counter = RequestCounter(ctx.session, budget, REQUEST_DELAY_SECONDS)
    try:
        with args.output.open("w", encoding="utf-8") as out:
            return _scrape(fgs, ctx, counter, args.ref, since, out)
    except Exception as exc:
        return _fail(f"{args.ref}: unexpected error: {type(exc).__name__}: {exc}")
    finally:
        _report_requests(counter.used)


def _scrape(fgs, ctx, counter: RequestCounter, ref: str, since: datetime | None, out) -> int:
    """Read the timeline into ``out``. Returns the exit code."""
    stop_before = since - OVERLAP if since else None
    newest = since
    written = old_in_a_row = 0
    stopped_early: str | None = None
    try:
        profile = fgs.Profile.from_username(ctx, username=ref)
        for post in profile.get_posts():
            # The timeline page already carries every field; read the model's data
            # directly, since its properties fetch the post again when a field is null.
            data = post._data
            created_at = _created_at(data.get("creation_time"))
            if stop_before and created_at and created_at < stop_before:
                old_in_a_row += 1
                if old_in_a_row >= OLD_IN_A_ROW:
                    break
                continue
            old_in_a_row = 0
            out.write(json.dumps({"item": raw_item(data)}, ensure_ascii=False) + "\n")
            out.flush()
            written += 1
            if created_at and (newest is None or created_at > newest):
                newest = created_at
            if written >= MAX_POSTS:
                stopped_early = f"post limit of {MAX_POSTS} reached"
                break
    except BudgetSpent as exc:
        stopped_early = str(exc)
    except fgs.SessionExpiredError as exc:
        return _fail(f"{ref}: session expired: {exc}", EXIT_SESSION_EXPIRED)
    except RateLimited as exc:
        return _fail(f"{ref}: rate limited or blocked: {exc}", EXIT_RATE_LIMITED)
    except fgs.ProfileNotFoundError as exc:
        return _fail(f"{ref}: page not found: {exc}", EXIT_SOURCE_UNAVAILABLE)
    except fgs.FacebookGqlScraperException as exc:
        return _fail(f"{ref}: facebook-gql-scraper failed: {type(exc).__name__}: {exc}")
    except requests.exceptions.RequestException as exc:
        # The library's session has no error handling around its HTTP calls.
        return _fail(f"{ref}: request failed: {type(exc).__name__}: {exc}")
    except (KeyError, TypeError) as exc:
        # The library indexes Facebook's responses without checks: a changed response
        # shape surfaces as a lookup error.
        return _fail(f"{ref}: unexpected Facebook response: {type(exc).__name__}: {exc}")

    if stopped_early is None:
        if newest is not None:
            out.write(json.dumps({"cursor": _iso(newest)}) + "\n")
    elif written == 0:
        return _fail(f"{ref}: read stopped early before any post was read: {stopped_early}")
    else:
        print(
            f"observe-warning: {ref}: read stopped early ({stopped_early}) after {written} posts;"
            " cursor not moved, older posts are still unread",
            file=sys.stderr,
        )
    print(f"facebook_page scraper: {ref}: {written} posts, {counter.used} requests", file=sys.stderr)
    return EXIT_OK


def _created_at(created: object) -> datetime | None:
    """The post's time, or None when unusable: the post is still written, so the ingest
    runner records it as an ingest error instead of one post ending the whole read."""
    if not created:
        return None
    try:
        return datetime.fromtimestamp(created, tz=timezone.utc)
    except (TypeError, ValueError, OverflowError, OSError):
        return None


def _cursor_time(cursor: str | None) -> datetime | None:
    if not cursor:
        return None
    try:
        moment = datetime.fromisoformat(cursor.replace("Z", "+00:00"))
    except ValueError as exc:
        raise ValueError(f"cursor {cursor!r} is not an ISO time: {exc}") from exc
    if moment.tzinfo is None:
        raise ValueError(f"cursor {cursor!r} has no time zone")
    return moment


def _budget(raw: str | None) -> int:
    if raw is None or not raw.strip():
        return DEFAULT_BUDGET
    try:
        budget = int(raw)
    except ValueError as exc:
        raise ValueError(f"OBSERVE_REQUEST_BUDGET={raw!r} is not an integer") from exc
    if budget < 0:
        raise ValueError(f"OBSERVE_REQUEST_BUDGET={raw!r} is negative")
    return budget


def _report_requests(used: int) -> None:
    path = os.environ.get("OBSERVE_REQUESTS_FILE")
    if not path:
        return
    try:
        Path(path).write_text(f"{used}\n", encoding="utf-8")
    except OSError as exc:
        # The job then charges the whole budget; say why.
        print(f"facebook_page scraper: cannot write requests used to {path}: {exc}", file=sys.stderr)


def _iso(moment: datetime) -> str:
    return moment.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")


def _fail(message: str, code: int = EXIT_ERROR) -> int:
    print(f"facebook_page scraper: {message}", file=sys.stderr)
    return code


if __name__ == "__main__":
    sys.exit(main())
