"""RSS scraper program: fetch a feed URL and write its items as a scraper output file.

``python -m observe.ingest.scrapers.rss --ref URL --output PATH [--cursor C]``

RSS has no paging, so the cursor is ignored and no cursor line is written.
Exit codes (scraper contract):
- 0: feed fetched and split into raw items (an RSS feed with no items is still 0);
- 3: HTTP 403 or 429 (blocked or rate limited);
- 4: source unavailable: any other non-2xx status, an empty body, or a body that is
  not an RSS feed (``split_feed`` raises ``FeedError``);
- 1: network or local error.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import httpx

from observe.ingest import scraper_output
from observe.ingest.platforms.rss import FeedError, split_feed

USER_AGENT = "Mozilla/5.0 project-observe"
TIMEOUT_SECONDS = 30.0

EXIT_OK, EXIT_ERROR, EXIT_RATE_LIMITED, EXIT_SOURCE_UNAVAILABLE = 0, 1, 3, 4


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="observe-scraper-rss")
    parser.add_argument("--ref", required=True, help="feed URL")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--cursor", help="ignored: RSS has no paging")
    parser.add_argument("--credentials", help="ignored: RSS needs no login")
    args = parser.parse_args(argv)

    try:
        response = httpx.get(
            args.ref, headers={"User-Agent": USER_AGENT}, timeout=TIMEOUT_SECONDS, follow_redirects=True
        )
    except httpx.HTTPError as exc:
        print(f"rss scraper: fetching {args.ref} failed: {type(exc).__name__}: {exc}", file=sys.stderr)
        return EXIT_ERROR
    if response.status_code in (403, 429):
        print(f"rss scraper: {args.ref}: HTTP {response.status_code} (blocked or rate limited)", file=sys.stderr)
        return EXIT_RATE_LIMITED
    if not response.is_success:
        print(f"rss scraper: {args.ref}: HTTP {response.status_code}", file=sys.stderr)
        return EXIT_SOURCE_UNAVAILABLE
    if response.history:
        print(f"rss scraper: {args.ref} redirected to {response.url}", file=sys.stderr)
    try:
        items = split_feed(response.content)
    except FeedError as exc:
        print(f"rss scraper: {args.ref}: {exc}", file=sys.stderr)
        return EXIT_SOURCE_UNAVAILABLE
    try:
        scraper_output.write(args.output, items)
    except OSError as exc:
        print(f"rss scraper: cannot write {args.output}: {exc}", file=sys.stderr)
        return EXIT_ERROR
    print(f"rss scraper: {args.ref}: {len(items)} items", file=sys.stderr)
    return EXIT_OK


if __name__ == "__main__":
    sys.exit(main())
