"""threads scraper program: read Threads logged out, through the vendored scraper
(observe/ingest/vendor/threads_scraper; docs/research/threads-integration.md B.3).

``python -m observe.ingest.scrapers.threads --mode user --ref HANDLE --output PATH
[--cursor CURSOR]``

Mode ``user`` (platform ``threads_user``) reads an account's Threads tab: its own threads,
newest first, 25 to a page. Each thread (a post and the author's continuations) is written to
the output file and flushed as soon as it is read, as a raw item of
``observe.ingest.platforms.threads_post``.

Cursor: JSON text ``{"user_id": "<numeric id>", "newest": "<UTC ISO>" | null}``.
- ``user_id``: the account's numeric id, looked up from the handle on a first run (one
  request) and kept, so later runs read the tab straight away: one request a run. A handle
  renamed since still reads by id, with an ``observe-warning:`` line naming the new handle.
- ``newest``: the newest thread time read so far. A thread published at or before it was
  stored by an earlier run; reading stops after ``OLD_IN_A_ROW`` stored threads in a row, a
  pinned thread not counting (it sits at the top whatever its age). When a whole page is new,
  the next page is read, up to ``MAX_PAGES``; stopping there moves the cursor anyway (freshness
  beats completeness), with a warning that older threads may have been missed. A first run
  (no ``newest``) reads one page: there is no backfill.
- A run that fails writes no cursor line. A spent budget keeps a stored cursor (the next run
  retries), but a first run keeps the id it looked up, with ``newest`` null.

Egress: the job leases the egress identity (an account of the ``threads`` pool) and passes its
credential file, ``{"egress": "direct"}``: Threads read straight from this host's address. It is
checked before anything is sent (``load_egress``); anything else, a proxy included, is refused
with exit 1 until proxies are built (docs/research/threads-integration.md B.5). Error messages
never quote the file, which may one day hold a proxy's password.

Requests: every request goes through the vendored transport's hook
(``fetch.before_request``), which counts it, spaces it from the previous one by a jittered
delay, and stops the read before going past ``$OBSERVE_REQUEST_BUDGET`` (default
``DEFAULT_BUDGET``; there is no lease without an account). The count is written to
``$OBSERVE_REQUESTS_FILE`` whatever the outcome. The vendored transport sends each request
once: a block is never retried.

Exit codes (scraper contract):
- 0: the read ended normally, including a stop at the page limit or a spent budget;
- 3: blocked: HTTP 401/403/429, or a page where JSON was expected (a login wall);
- 4: the account wasn't found, or its first page came back empty (logged-out reads
  degrading look like this, so it isn't a quiet success);
- 1: a stale query (an "execution error": the doc_ids need a re-harvest, VENDORED.md), a
  rejected paging cursor, any other upstream or transport error, a bad cursor or budget, an
  unexpected error. Exit 2 (session expired) never applies: there is no session.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import re
import sys
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

from observe.ingest.egress import load_egress
from observe.ingest.platforms.threads_post import raw_item
from observe.ingest.vendor.threads_scraper.threads import fetch, parsers, refs, users

EXIT_OK, EXIT_ERROR, EXIT_RATE_LIMITED, EXIT_SOURCE_UNAVAILABLE = 0, 1, 3, 4

PLATFORMS = {"user": "threads_user"}
OLD_IN_A_ROW = 3
MAX_PAGES = 2
DEFAULT_BUDGET = 3
REQUEST_DELAY_SECONDS = 2.0
HOVERCARD_QUERY = "BarcelonaUsernameHovercardImplDirectQuery"

_USER_ID = re.compile(r"^[0-9]{1,30}$")
# The vendored transport's own hook (a no-op), put back after each run.
_NO_HOOK = fetch.before_request


class BudgetSpent(RuntimeError):
    """The next request would go past the run's request budget."""


class RequestCounter:
    """The vendored transport's request hook for one run: counts each request, spaces it from
    the previous one, and raises BudgetSpent instead of sending past the budget. Locked, in
    case anything sends in parallel (the vendored ``run_parallel``)."""

    def __init__(self, budget: int, delay: float) -> None:
        self.used = 0
        self._budget = budget
        self._delay = delay
        self._lock = threading.Lock()

    def __call__(self, kind: str, url: str) -> None:
        with self._lock:
            if self.used >= self._budget:
                raise BudgetSpent(f"request budget of {self._budget} spent")
            if self.used and self._delay:
                # Jitter so requests don't arrive on a fixed beat.
                time.sleep(self._delay * random.uniform(0.7, 1.5))
            self.used += 1


class _Arguments(argparse.ArgumentParser):
    """Bad arguments exit 1 (an error), not argparse's 2, which the contract reads as an
    expired session."""

    def error(self, message: str):
        self.print_usage(sys.stderr)
        print(f"threads scraper: {message}", file=sys.stderr)
        raise SystemExit(EXIT_ERROR)


def main(argv: list[str] | None = None) -> int:
    parser = _Arguments(prog="observe-scraper-threads")
    parser.add_argument("--mode", required=True, choices=sorted(PLATFORMS))
    parser.add_argument("--ref", required=True, help="the account's Threads handle, without @")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--cursor", help='{"user_id": ..., "newest": ...} from the last run')
    parser.add_argument("--credentials", type=Path, help="the leased egress identity's file")
    try:
        args = parser.parse_args(argv)
    except SystemExit as exc:  # usage errors (exit 1) and --help (exit 0)
        return int(exc.code or 0)

    counter = RequestCounter(0, 0)  # until the budget is known: nothing can be sent
    try:
        try:
            cursor = _cursor(args.cursor)
            budget = _budget(os.environ.get("OBSERVE_REQUEST_BUDGET"))
            if args.credentials is not None:
                load_egress(args.credentials)  # direct: the vendored session's default
        except ValueError as exc:
            return _fail(str(exc))
        counter = RequestCounter(budget, REQUEST_DELAY_SECONDS)
        fetch.before_request = counter
        try:
            with args.output.open("w", encoding="utf-8") as out:
                return _read_user(args.ref, cursor, PLATFORMS[args.mode], out)
        except Exception as exc:
            return _fail(f"{args.ref}: unexpected error: {type(exc).__name__}: {exc}")
    finally:
        fetch.before_request = _NO_HOOK
        _report_requests(counter.used)


def _read_user(ref: str, cursor: dict | None, platform: str, out) -> int:
    """Read the account's tab into ``out``. Returns the exit code."""
    user_id = cursor["user_id"] if cursor else None
    since = cursor["newest"] if cursor else None
    newest = since
    written = pages = 0
    budget_spent: str | None = None
    page_limit_hit = False
    try:
        if user_id is None:
            user_id = _look_up(ref)
        page_cursor = None
        while True:
            threads, page_cursor = _tab_page(user_id, page_cursor)
            pages += 1
            if pages == 1 and not threads:
                return _fail(f"{ref}: empty response: the first page has no threads", EXIT_SOURCE_UNAVAILABLE)
            if pages == 1:
                _check_handle(ref, threads)
            stop = reached_stored = False
            old_in_a_row = 0
            for thread in threads:
                root = thread["posts"][0]
                published = _published(root)
                if not root.get("is_pinned_to_profile"):
                    old = since is not None and published is not None and published <= since
                    old_in_a_row = old_in_a_row + 1 if old else 0
                    reached_stored = reached_stored or old
                out.write(json.dumps({"item": raw_item(thread, platform)}, ensure_ascii=False) + "\n")
                out.flush()
                written += 1
                if published is not None and (newest is None or published > newest):
                    newest = published
                if old_in_a_row >= OLD_IN_A_ROW:
                    stop = True
                    break
            # A first run reads one page; so does a read that reached stored threads (the next
            # page would be older still) or the end of the timeline.
            if stop or reached_stored or since is None or page_cursor is None:
                break
            if pages >= MAX_PAGES:
                page_limit_hit = True
                break
    except BudgetSpent as exc:
        budget_spent = str(exc)
    except fetch.ThreadsBlocked as exc:
        return _fail(f"{ref}: blocked: {exc}", EXIT_RATE_LIMITED)
    except fetch.ThreadsNotFound as exc:
        return _fail(f"{ref}: not found: {exc}", EXIT_SOURCE_UNAVAILABLE)
    except fetch.ThreadsExecutionError as exc:
        return _fail(f"{ref}: {exc}: a stale query? re-harvest the doc_ids in the vendored queries.py (VENDORED.md)")
    except fetch.ThreadsBadRequest as exc:
        return _fail(f"{ref}: Threads rejected the request: {exc}")
    except fetch.ThreadsUpstreamError as exc:
        return _fail(f"{ref}: Threads read failed: {exc}")

    if budget_spent is None or since is None:
        # A first run keeps the id it found even when the budget stopped it (newest may be null).
        if user_id is not None:
            out.write(json.dumps({"cursor": json.dumps({"user_id": user_id, "newest": _iso(newest)})}) + "\n")
    if budget_spent is not None:
        print(
            f"observe-warning: {ref}: read stopped early ({budget_spent}) after {written} threads;"
            " the next run retries",
            file=sys.stderr,
        )
    if page_limit_hit:
        print(
            f"observe-warning: {ref}: read stopped at the page limit of {MAX_PAGES}; cursor moved"
            " to the newest thread, older unread threads may have been missed",
            file=sys.stderr,
        )
    print(f"threads scraper: {ref}: {written} threads, {pages} pages", file=sys.stderr)
    return EXIT_OK


def _look_up(ref: str) -> str:
    """The account's numeric id from its handle (one request). ThreadsNotFound when the
    handle isn't on Threads."""
    try:
        username = refs.resolve_user(ref)["username"]
    except ValueError as exc:
        raise fetch.ThreadsNotFound(f"{ref!r} is not a Threads handle: {exc}") from exc
    if username is None:
        raise fetch.ThreadsNotFound(f"{ref!r} is not a Threads handle (a numeric id?)")
    data = fetch.graphql(HOVERCARD_QUERY, username=username)
    user = data.get("user")
    if user is None:
        raise fetch.ThreadsNotFound(f"@{username} not found on Threads")
    uid = str(user.get("pk") or user.get("id") or "") if isinstance(user, dict) else ""
    if not _USER_ID.match(uid):
        # Not "not found": the answer changed shape, which needs a look at the vendored code.
        raise fetch.ThreadsUpstreamError(f"unexpected lookup answer for @{username}: user {str(user)[:200]}")
    return uid


def _tab_page(user_id: str, page_cursor: str | None) -> tuple[list[dict], str | None]:
    """One page of the account's Threads tab: (threads, the next page's cursor or None).
    The vendored ``users._tab`` with the id given instead of looked up again."""
    try:
        data = fetch.graphql(
            users.TAB_QUERIES["threads"], retry_execution_errors=False, userID=user_id, after=page_cursor,
            before=None, first=users.PAGE_SIZE, last=None, allow_page_info_for_lox_user=True,
        )
    except fetch.ThreadsExecutionError as exc:
        if page_cursor:
            raise fetch.ThreadsBadRequest(f"{users.INVALID_CURSOR} ({exc})") from exc
        raise
    connection = data.get("mediaData") or {}
    threads = parsers.threads_list(connection.get("edges"))
    next_cursor, _more = parsers.page_info(connection)
    return threads, next_cursor


def _check_handle(ref: str, threads: list[dict]) -> None:
    """Warn when the account's own posts carry another handle: renamed since the id was kept."""
    wanted = ref.strip().lstrip("@").lower()
    for thread in threads:
        root = thread["posts"][0]
        author = root.get("author") or {}
        if root.get("type") != "repost" and author.get("username"):
            if author["username"].lower() != wanted:
                print(f"observe-warning: {ref}: the account is now @{author['username']}; reading by its id",
                      file=sys.stderr)
            return


def _published(post: dict) -> datetime | None:
    """The post's time, or None when missing: the thread is still written, and the platform
    adapter then estimates it."""
    value = post.get("published_at")
    if not isinstance(value, str):
        return None
    try:
        return datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        # The vendored parser writes ISO or null, so this means its format changed: the item
        # still goes out, and ingest records the unreadable time as an ingest error.
        print(f"observe-warning: threads: post {post.get('id')}: unreadable time {value!r}", file=sys.stderr)
        return None


def _cursor(raw: str | None) -> dict | None:
    if not raw:
        return None
    try:
        value = json.loads(raw)
    except ValueError as exc:
        raise ValueError(f"cursor {raw!r} is not this platform's JSON cursor: {exc}") from exc
    if not isinstance(value, dict) or not isinstance(value.get("user_id"), str) or not _USER_ID.match(value["user_id"]):
        raise ValueError(f"cursor {raw!r} has no numeric user_id")
    newest = value.get("newest")
    if newest is None:
        return {"user_id": value["user_id"], "newest": None}
    try:
        moment = datetime.fromisoformat(str(newest).replace("Z", "+00:00"))
    except ValueError as exc:
        raise ValueError(f"cursor {raw!r}: newest is not an ISO time: {exc}") from exc
    if moment.tzinfo is None:
        raise ValueError(f"cursor {raw!r}: newest has no time zone")
    return {"user_id": value["user_id"], "newest": moment}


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
        print(f"threads scraper: cannot write requests used to {path}: {exc}", file=sys.stderr)


def _iso(moment: datetime | None) -> str | None:
    return moment.astimezone(timezone.utc).isoformat().replace("+00:00", "Z") if moment else None


def _fail(message: str, code: int = EXIT_ERROR) -> int:
    print(f"threads scraper: {message}", file=sys.stderr)
    return code


if __name__ == "__main__":
    sys.exit(main())
