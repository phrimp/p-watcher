"""facebook_page scraper program: read a page's timeline with a leased Facebook account.

``python -m observe.ingest.scrapers.facebook_page --ref USERNAME --output PATH
--credentials COOKIES.json [--cursor CURSOR]``

Uses facebook-gql-scraper (pinned, reviewed commit; see pyproject.toml) the way the
prototype's timeline probe did: ``Profile.from_username(ctx, ref).get_posts()``, with
``debug=False`` (the library's debug dump writes the session cookies to disk) and
``quiet=True``. The library keeps doc ids and the fb_dtsg token in a state file it writes:
``<cookies stem>-<hash of the cookie file's full path and contents>.state.json`` (renewed
cookies start a new state: the old session's token doesn't work with them) in
``$OBSERVE_SCRAPER_STATE_DIR`` (the ``scraper-state`` volume), else in
``<temp dir>/observe-scraper-state``. Never next to the cookies, which are mounted
read-only.

Reading: newest post first, at most ``MAX_POSTS`` per run. Each post is written to the
output file (and flushed) as soon as it is read, as a facebook_page raw item
(``observe.ingest.platforms.facebook_page``).

Cursor: the newest ``creation_time`` read so far, as UTC ISO text
(``2026-11-04T07:00:51Z``). A post created at or before the cursor was stored by an
earlier run. With a cursor, reading stops after ``OLD_IN_A_ROW`` stored posts in a row
(pinned posts and out-of-order timelines make a single old post no reason to stop), so a
run pages back only as far as the posts it hasn't seen: it spends the account's requests
on new posts. Stored posts that came on a page already fetched are still written, since
refreshing their engagement costs nothing. A read reaching stored posts or the end of the
timeline moves the cursor to the newest post. So does a first run (no stored
cursor), however it stopped: there is no backfill. With a stored cursor, stopping at the
post limit still moves it (freshness beats completeness for a live feed, and more than
``MAX_POSTS`` posts between runs only follows a long outage), with an ``observe-warning:``
stderr line about the gap, which the job prints. Stopping because the budget is spent
keeps the stored cursor, with the same kind of warning: budgets refill hourly, so the next
run retries. A run that failed writes no cursor line.

Requests: every HTTP request the library sends is counted (redirect hops included) and
the count is written to ``$OBSERVE_REQUESTS_FILE`` whatever the outcome; if the program
fails while setting up the library, the count is unknown and nothing is written. No
request is sent past ``$OBSERVE_REQUEST_BUDGET`` (default ``DEFAULT_BUDGET``): reading stops
there. Requests are spaced by a jittered delay.

Exit codes (scraper contract):
- 0: the read ended normally, including a stop at the post limit or a spent budget (even
  before any post: running out of budget is not an account error or a failed run);
- 2: the session expired (``SessionExpiredError``): the account is marked dead;
- 3: rate limited or blocked: HTTP 429, a GraphQL rate-limit/block error, or a
  redirect to a checkpoint page (from any host, the script host included), also when the
  library swallowed it during operation discovery;
- 4: the page was not found (``ProfileNotFoundError``);
- 1: any other library error, HTTP/network error, bad cookie file, local error, or the
  script download cap hit during discovery (the message says so).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import re
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

from urllib.parse import urlsplit

import requests

from observe.ingest.platforms.facebook_page import raw_item

EXIT_OK, EXIT_ERROR, EXIT_SESSION_EXPIRED, EXIT_RATE_LIMITED, EXIT_SOURCE_UNAVAILABLE = 0, 1, 2, 3, 4

MAX_POSTS = 30
OLD_IN_A_ROW = 3
DEFAULT_BUDGET = 20
REQUEST_DELAY_SECONDS = 2.0
# Facebook's static script host. The library downloads bundles from it to find operation
# ids on a first run. These aren't logged-in activity, so they don't spend the account's
# budget, and they aren't spaced out. The cap stops a runaway download loop.
_STATIC_HOST_SUFFIX = ".fbcdn.net"
MAX_STATIC_DOWNLOADS = 300

# GraphQL error codes Facebook uses for "rate limit exceeded" and "temporarily blocked".
_BLOCKED_CODES = re.compile(r'"code"\s*:\s*(1675004|368)\b')


class RateLimited(RuntimeError):
    """Facebook answered with a rate-limit or block response."""


class BudgetSpent(RuntimeError):
    """The next request would go past the account's request budget."""


class StaticDownloadLimit(RuntimeError):
    """More script downloads than any operation discovery should need."""


class RequestCounter:
    """Wraps a requests.Session's ``send``: counts, spaces and checks account requests.

    Downloads from Facebook's static host pass through with their own cap. Any other
    host counts, including one that can't be determined. Every response, static ones
    included, is checked for a rate limit or a checkpoint.

    The library swallows exceptions per script during operation discovery, so a stop
    (spent budget, rate limit, script cap) is remembered in ``stopped``, and every later
    send raises it again without sending: a flagged account makes no further request.
    """

    def __init__(self, session: requests.Session, budget: int, delay: float) -> None:
        self.used = 0
        self.static_downloads = 0
        self.stopped: BudgetSpent | RateLimited | StaticDownloadLimit | None = None
        self._budget = budget
        self._delay = delay
        self._send = session.send
        session.send = self.send  # Session.request and redirects both go through send()

    def send(self, request, **kwargs):
        if self.stopped is not None:
            raise type(self.stopped)(f"stopped earlier: {self.stopped}")
        try:
            return self._checked_send(request, **kwargs)
        except (BudgetSpent, RateLimited, StaticDownloadLimit) as exc:
            self.stopped = exc
            raise

    def _checked_send(self, request, **kwargs):
        host = urlsplit(getattr(request, "url", None) or "").hostname or ""
        if host.endswith(_STATIC_HOST_SUFFIX):
            if self.static_downloads >= MAX_STATIC_DOWNLOADS:
                raise StaticDownloadLimit(f"the cap of {MAX_STATIC_DOWNLOADS} script downloads was hit")
            self.static_downloads += 1
            return _check(self._send(request, **kwargs))
        if self.used >= self._budget:
            raise BudgetSpent(f"request budget of {self._budget} spent")
        if self.used and self._delay:
            # Jitter so requests don't arrive on a fixed beat.
            time.sleep(self._delay * random.uniform(0.7, 1.5))
        self.used += 1
        return _check(self._send(request, **kwargs))


def _check(response):
    """Raises RateLimited when Facebook answered with a rate limit, block or checkpoint."""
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

        state_dir = _state_dir()
        state_dir.mkdir(parents=True, exist_ok=True)
        try:
            state_name = _state_file_name(credentials)
        except OSError as exc:
            _report_requests(0)  # read before anything is sent
            return _fail(f"cannot load cookies: {exc}")
        ctx = fgs.FacebookContext(
            cookies_file=str(credentials),
            state_file=str(state_dir / state_name),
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
    newest = since
    written = old_in_a_row = 0
    budget_spent: str | None = None
    post_limit_hit = False
    try:
        profile = fgs.Profile.from_username(ctx, username=ref)
        for post in profile.get_posts():
            # The timeline page already carries every field; read the model's data
            # directly, since its properties fetch the post again when a field is null.
            data = post._data
            created_at = _created_at(data.get("creation_time"))
            stored = since is not None and created_at is not None and created_at <= since
            old_in_a_row = old_in_a_row + 1 if stored else 0
            out.write(json.dumps({"item": raw_item(data)}, ensure_ascii=False) + "\n")
            out.flush()
            written += 1
            if created_at and (newest is None or created_at > newest):
                newest = created_at
            if old_in_a_row >= OLD_IN_A_ROW:
                break
            if written >= MAX_POSTS:
                post_limit_hit = True
                break
    except BudgetSpent as exc:
        budget_spent = str(exc)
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
    except (LookupError, TypeError) as exc:
        # Operation discovery swallows errors per script, our stops included, and then
        # raises LookupError: the stop is the real reason.
        stop = counter.stopped
        if isinstance(stop, BudgetSpent):
            budget_spent = f"request budget spent during discovery: {exc}"
        elif isinstance(stop, RateLimited):
            return _fail(f"{ref}: rate limited or blocked during discovery: {stop}", EXIT_RATE_LIMITED)
        elif isinstance(stop, StaticDownloadLimit):
            return _fail(f"{ref}: operation discovery stopped, {stop}: {exc}")
        else:
            # The library also indexes Facebook's responses without checks, so a changed
            # response shape surfaces here too.
            return _fail(f"{ref}: unexpected Facebook response: {type(exc).__name__}: {exc}")

    # A first run has nothing to resume, so any stop sets the cursor: no backfill. With a
    # stored cursor, a spent budget keeps it (budgets refill hourly, the next run retries).
    keep_cursor = budget_spent is not None and since is not None
    if newest is not None and not keep_cursor:
        out.write(json.dumps({"cursor": _iso(newest)}) + "\n")
    if budget_spent is not None and (keep_cursor or written == 0):
        print(
            f"observe-warning: {ref}: read stopped early ({budget_spent}) after {written} posts;"
            " cursor not moved, the next run retries",
            file=sys.stderr,
        )
    if post_limit_hit and since is not None:
        print(
            f"observe-warning: {ref}: read stopped at the post limit of {MAX_POSTS}; cursor moved"
            " to the newest post, older unread posts may have been missed",
            file=sys.stderr,
        )
    print(
        f"facebook_page scraper: {ref}: {written} posts, {counter.used} requests,"
        f" {counter.static_downloads} script downloads",
        file=sys.stderr,
    )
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


def _state_file_name(credentials: Path) -> str:
    """One state file per cookie file and session: the state holds the session's fb_dtsg
    token, which the library doesn't refresh. Two accounts' files can share a stem (other
    folder, other extension), and renewed cookies replace the file at the same path, so the
    name hashes the full path and the file's contents, with the stem in front for people
    reading the folder. Raises OSError when the cookie file can't be read."""
    digest = hashlib.sha256()
    digest.update(os.path.abspath(credentials).encode("utf-8"))
    digest.update(b"\0")
    digest.update(credentials.read_bytes())
    return f"{credentials.stem}-{digest.hexdigest()[:16]}.state.json"


def _state_dir() -> Path:
    configured = os.environ.get("OBSERVE_SCRAPER_STATE_DIR", "").strip()
    return Path(configured) if configured else Path(tempfile.gettempdir()) / "observe-scraper-state"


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
