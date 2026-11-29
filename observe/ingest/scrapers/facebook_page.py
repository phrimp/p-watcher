"""facebook_page scraper program: read a page's timeline logged out, or with a leased
Facebook account.

``python -m observe.ingest.scrapers.facebook_page --ref USERNAME --output PATH
--credentials FILE.json [--cursor CURSOR]``

Mode (docs/specs/facebook-anonymous.md): the leased credential file decides. An egress file
(``{"egress": "direct"}``, the ``facebook_anon`` pool's one "account") reads logged out:
``FacebookContext()`` with no cookie file, its state (doc ids only) in
``anonymous-<egress file stem>.state.json``. A cookie file (a ``facebook_page`` account)
reads logged in, as below. A run is always one mode; the job falls back to an account when
a logged-out run exits 3.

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

Logged out, every way Facebook refuses the read exits 3 (``_logged_out_refusal``): a
GraphQL "Unauthorized logged out query" (``LoginRequiredError``) or "Rate limit exceeded"
(code 1675004 included, until the trial shows whether it is permanent), HTTP 429, a
checkpoint, a redirect to the login page, a login page or the security interstitial served
as HTTP 200, or HTML where GraphQL answers JSON. So does a timeline that ends before the
stored posts when there is a stored cursor: what Facebook serves logged out may stop at the
newest post, so its end isn't the timeline's; and so does a read that wrote no post at all
(kind ``empty``, or ``budget_spent`` when the budget ran out first: the library retries a
refused request until it does). Each prints ``observe-warning: <ref>:
anonymous read refused (<kind>): <Facebook's error text and code>`` (kinds:
``REFUSAL_KINDS``; ``observe.ingest.refusals`` says which cool the egress), keeps the posts already written and writes no cursor line: the account
run reads from the top and ingest drops the duplicates.

Exit codes (scraper contract):
- 0: the read ended normally, including a stop at the post limit or a spent budget (even
  before any post: running out of budget is not an account error or a failed run);
- 2: the session expired (``SessionExpiredError``): the account is marked dead;
- 3: rate limited or blocked: HTTP 429, a GraphQL rate-limit/block error (the library's
  ``RateLimitExceededError`` too), or a redirect to a checkpoint page (from any host, the
  script host included), also when the library swallowed it during operation discovery;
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

from observe.ingest.egress import EgressError, load_egress
from observe.ingest.refusals import ADDRESS_KINDS, PAGE_KINDS, warning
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

# What an anonymous read's refusal warning says before its kind: "<ref>: anonymous read refused
# (<kind>): <Facebook's words>". Status counts fallbacks by kind from it.
REFUSAL_KINDS = ADDRESS_KINDS + PAGE_KINDS

# GraphQL error codes Facebook uses for "rate limit exceeded" and "temporarily blocked".
_BLOCKED_CODES = re.compile(r'"code"\s*:\s*(1675004|368)\b')


class RateLimited(RuntimeError):
    """Facebook answered with a rate-limit or block response, or (logged out) refused the
    read. ``kind`` names the refusal for the trial's counts (``REFUSAL_KINDS``), ``detail`` is
    Facebook's own error text and code, or what was seen instead."""

    def __init__(self, message: str, kind: str = "blocked", detail: str | None = None) -> None:
        super().__init__(message)
        self.kind = kind
        self.detail = detail or message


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

    def __init__(self, session: requests.Session, budget: int, delay: float, anonymous: bool = False) -> None:
        self.used = 0
        self.anonymous = anonymous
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
            return _check(self._send(request, **kwargs), static=True)
        if self.used >= self._budget:
            raise BudgetSpent(f"request budget of {self._budget} spent")
        if self.used and self._delay:
            # Jitter so requests don't arrive on a fixed beat.
            time.sleep(self._delay * random.uniform(0.7, 1.5))
        self.used += 1
        return _check(self._send(request, **kwargs), anonymous=self.anonymous)


def _check(response, *, anonymous: bool = False, static: bool = False):
    """Raises RateLimited when Facebook answered with a rate limit, block or checkpoint, and,
    reading logged out, when it refused the read (``_logged_out_refusal``)."""
    if response.status_code == 429:
        raise RateLimited(f"HTTP 429 from {response.url}", "http_429", "HTTP 429")
    location = response.headers.get("location") or ""
    if "/checkpoint/" in location or "/checkpoint/" in response.url:
        raise RateLimited(f"account sent to a checkpoint ({response.url})", "checkpoint",
                          f"checkpoint {location or response.url}")
    if anonymous and not static:
        _logged_out_refusal(response, location)
    if "/api/graphql/" in response.url and _BLOCKED_CODES.search(response.text):
        detail = _graphql_error_detail(response.text) or "a GraphQL rate-limit or block code"
        kind = "blocked" if re.search(r'"code"\s*:\s*368\b', response.text) else "rate_limit"
        raise RateLimited(f"GraphQL rate-limit or block error from {response.url}: {detail}", kind, detail)
    return response


# The security interstitial, served as HTTP 200 (tamnd/facebook-cli, fb/page.go).
_INTERSTITIAL = "blocked by our security systems"
_LOGIN_FORM_QUERY = "useCometLogInFormQuery"
# Operations a real page, post or video page carries beside the login form logged out.
_CONTENT_QUERIES = ("ProfileComet", "CometSinglePost", "CometVideo", "CometPhoto")


def _is_login_path(path: str) -> bool:
    # Not a page whose username starts with "login" (/loginvn).
    return path in ("/login", "/login.php") or path.startswith("/login/")


def _is_html(response, text: str) -> bool:
    content_type = (response.headers.get("content-type") or "").lower()
    return "text/html" in content_type or text.lstrip().startswith("<")


def _logged_out_refusal(response, location: str) -> None:
    """Facebook's ways of refusing a logged-out reader (docs/specs/facebook-anonymous.md):
    a GraphQL "Unauthorized logged out query" or "Rate limit exceeded", a "Your request
    couldn't be processed" error summary (the library would retry it until the budget is
    spent), a redirect to the login page, a login page or the security interstitial served as
    HTTP 200, or HTML where the GraphQL endpoint answers JSON. Raises RateLimited."""
    url = response.url or ""
    for where in (location, url):
        path = urlsplit(where).path
        if _is_login_path(path):
            raise RateLimited(f"sent to the login page ({where})", "login_wall", f"redirect to {path}")
    text = response.text or ""
    html = _is_html(response, text)
    if html and _INTERSTITIAL in text:
        raise RateLimited(f"security interstitial at {url}", "blocked", f"page says {_INTERSTITIAL!r}")
    if "/api/graphql/" in url:
        if text.lstrip().startswith("<"):
            raise RateLimited(f"login wall at {url}", "login_wall", "HTML where JSON was expected")
        summary = _error_summary(text)
        if summary is not None:
            raise RateLimited(f"request refused at {url}: {summary}", "request_refused", summary)
        detail = _graphql_error_detail(text)
        if detail and "Unauthorized logged out query" in detail:
            raise RateLimited(f"logged-out query refused at {url}: {detail}", "login_required", detail)
        if detail and "Rate limit exceeded" in detail:
            raise RateLimited(f"logged-out rate limit at {url}: {detail}", "rate_limit", detail)
        return
    # A page answered with the login form alone: the login wall at the page's own URL.
    if (urlsplit(url).path.strip("/") and _LOGIN_FORM_QUERY in text
            and not any(query in text for query in _CONTENT_QUERIES)):
        raise RateLimited(f"login wall at {url}", "login_wall", "a login page instead of the page")


def _error_summary(text: str) -> str | None:
    """Facebook's "Your request couldn't be processed" answer (``for (;;);{"error": N,
    "errorSummary": ...}``), which the library takes for a stale token and retries without
    limit logged out, as "summary (error N)"; None for anything else."""
    if not text.startswith("for (;;);"):
        return None
    try:
        data = json.loads(text.removeprefix("for (;;);"))
    except (json.JSONDecodeError, ValueError):
        return None
    if not isinstance(data, dict) or data.get("errorSummary") != "Your request couldn't be processed":
        return None
    code = data.get("error")
    return f"{data['errorSummary']} (error {code})" if code is not None else str(data["errorSummary"])


def _graphql_error_detail(text: str) -> str | None:
    """The first GraphQL error's message and code, as "message (code N)"; None when the body
    holds none. Facebook can prefix ``for (;;);`` and stream several JSON lines."""
    body = text.removeprefix("for (;;);").strip()
    for candidate in (body, body.split("\n", 1)[0]):
        try:
            data = json.loads(candidate)
        except (json.JSONDecodeError, ValueError):
            continue
        errors = data.get("errors") if isinstance(data, dict) else None
        if not isinstance(errors, list) or not errors or not isinstance(errors[0], dict):
            return None
        message = str(errors[0].get("message") or errors[0].get("summary") or "no message")
        code = errors[0].get("code")
        return f"{message} (code {code})" if code is not None else message
    return None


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
        egress = _egress_of(credentials)
    except EgressError as exc:
        _report_requests(0)  # read before anything is sent
        return _fail(str(exc))
    try:
        import facebook_gql_scraper as fgs

        state_dir = _state_dir()
        state_dir.mkdir(parents=True, exist_ok=True)
        if egress is not None:
            # Logged out: no cookies; the state holds only doc ids, shared by every
            # anonymous read through this egress.
            ctx = fgs.FacebookContext(
                state_file=str(state_dir / anonymous_state_file_name(credentials)),
                quiet=True,
                debug=False,
            )
        else:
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

    counter = RequestCounter(ctx.session, budget, REQUEST_DELAY_SECONDS, anonymous=egress is not None)
    try:
        with args.output.open("w", encoding="utf-8") as out:
            return _scrape(fgs, ctx, counter, args.ref, since, out)
    except Exception as exc:
        return _fail(f"{args.ref}: unexpected error: {type(exc).__name__}: {exc}")
    finally:
        _report_requests(counter.used)


def _egress_of(credentials: Path) -> str | None:
    """The egress the leased credential file names, or None for a cookie file (logged in).
    An egress file is a JSON object with an "egress" key (``observe.ingest.egress``); anything
    else is left to the library to load as cookies, as before. Raises EgressError for an
    egress file this program can't use."""
    try:
        value = json.loads(credentials.read_text("utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError):
        return None  # the library reports it as a cookie file it can't load
    if isinstance(value, dict) and "egress" in value:
        return load_egress(credentials)
    return None


def anonymous_state_file_name(credentials: Path) -> str:
    """The anonymous state file: ``anonymous-<egress label>.state.json``, the label being the
    egress file's stem (``/secrets/facebook_anon/<label>.json``)."""
    return f"anonymous-{credentials.stem}.state.json"


def _scrape(fgs, ctx, counter: RequestCounter, ref: str, since: datetime | None, out) -> int:
    """Read the timeline into ``out``. Returns the exit code."""
    newest = since
    written = old_in_a_row = 0
    reached_stored = False
    budget_spent: str | None = None
    post_limit_hit = False
    anonymous = counter.anonymous
    try:
        profile = fgs.Profile.from_username(ctx, username=ref)
        for post in profile.get_posts():
            # The timeline page already carries every field; read the model's data
            # directly, since its properties fetch the post again when a field is null.
            data = post._data
            created_at = _created_at(data.get("creation_time"))
            stored = since is not None and created_at is not None and created_at <= since
            reached_stored = reached_stored or stored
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
        return _rate_limited(ref, exc, anonymous, written)
    except fgs.RateLimitExceededError as exc:
        return _rate_limited(ref, RateLimited(str(exc), "rate_limit", f"library: {exc}"), anonymous, written)
    except fgs.LoginRequiredError as exc:
        if not anonymous:
            return _fail(f"{ref}: facebook-gql-scraper failed: {type(exc).__name__}: {exc}")
        return _rate_limited(ref, RateLimited(str(exc), "login_required", f"library: {exc}"), anonymous, written)
    except fgs.ProfileNotFoundError as exc:
        return _fail(f"{ref}: page not found: {exc}", EXIT_SOURCE_UNAVAILABLE)
    except fgs.FacebookGqlScraperException as exc:
        return _fail(f"{ref}: facebook-gql-scraper failed: {type(exc).__name__}: {exc}")
    except requests.exceptions.RequestException as exc:
        # The library's session has no error handling around its HTTP calls.
        return _fail(f"{ref}: request failed: {type(exc).__name__}: {exc}")
    except (LookupError, TypeError, ValueError) as exc:
        # Operation discovery swallows errors per script, our stops included, and then
        # raises LookupError: the stop is the real reason. A refusal the library swallowed
        # or tripped over (it parses whatever came back) is the real reason too.
        stop = counter.stopped
        if isinstance(stop, BudgetSpent):
            budget_spent = f"request budget spent during discovery: {exc}"
        elif isinstance(stop, RateLimited):
            return _rate_limited(ref, stop, anonymous, written, "during discovery")
        elif isinstance(stop, StaticDownloadLimit):
            return _fail(f"{ref}: operation discovery stopped, {stop}: {exc}")
        else:
            # The library also indexes Facebook's responses without checks, so a changed
            # response shape surfaces here too.
            return _fail(f"{ref}: unexpected Facebook response: {type(exc).__name__}: {exc}")

    if anonymous and written == 0 and budget_spent is not None:
        # Logged out, a budget spent before any post was read is what the library's retries
        # of a refused request look like: the account run reads instead.
        return _rate_limited(ref, RateLimited(
            "the budget was spent before any post", "budget_spent", f"{budget_spent}, no post read",
        ), anonymous, written)
    if anonymous and written == 0 and not post_limit_hit:
        # Logged out, no post at all, first run or not: the account run reads.
        return _rate_limited(ref, RateLimited("the timeline was empty", "empty", "no post served"),
                             anonymous, written)
    if (anonymous and since is not None and budget_spent is None and not post_limit_hit
            and not reached_stored):
        # Logged out, the timeline's end may only be the end of what Facebook serves to a
        # logged-out reader (the newest post or two): the account run reads the rest.
        return _rate_limited(ref, RateLimited(
            "the timeline ended before the stored posts", "timeline_ended",
            f"timeline ended after {written} posts, none of them stored yet",
        ), anonymous, written)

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
        f" {counter.static_downloads} script downloads"
        + (" (logged out)" if anonymous else ""),
        file=sys.stderr,
    )
    return EXIT_OK


def _rate_limited(ref: str, stop: RateLimited, anonymous: bool, written: int, when: str = "") -> int:
    """Exit 3. The posts already written stay in the output and no cursor line is written:
    the next run (the account's, when this one read logged out) reads from the top. Logged
    out, an ``observe-warning:`` line names the refusal's kind and Facebook's own words, so
    the trial can count them (``observe.ingest.refusals``)."""
    if anonymous:
        print(warning(ref, stop.kind, stop.detail, f"{written} posts kept, cursor not moved"), file=sys.stderr)
    return _fail(f"{ref}: rate limited or blocked{' ' + when if when else ''}: {stop}", EXIT_RATE_LIMITED)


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
