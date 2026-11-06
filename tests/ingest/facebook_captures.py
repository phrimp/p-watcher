"""Scraper output for the facebook_page tests, built from the recorded page captures.

The corpus captures (corpus/facebook_page, corpus-local/facebook_page; see the
manifests) were recorded by the timeline probe before the scraper program existed, in
the shape ``{username, name, posts[{id, created_at, url, text}], error}``:
``created_at`` is the library's ``creation_time`` written as ISO UTC, and ``text`` is the
post's title and text already joined by a newline. ``raw_items`` maps each post back to
the facebook_page raw item the scraper writes (``observe.ingest.platforms.facebook_page``):
same id and url, ``creation_time`` as the original epoch seconds, ``title`` null (the
capture no longer separates it) and no engagement fields (the probe did not keep them).
"""

from __future__ import annotations

import json
from datetime import datetime
from pathlib import Path

from observe.ingest import scraper_output


def raw_items(capture_path: Path) -> list[dict]:
    capture = json.loads(capture_path.read_text(encoding="utf-8"))
    return [
        {
            "id": post["id"],
            "creation_time": (
                int(datetime.fromisoformat(post["created_at"]).timestamp())
                if post["created_at"] else None
            ),
            "url": post["url"],
            "title": None,
            "text": post["text"],
        }
        for post in capture["posts"]
    ]


def write_output(path: Path, items: list[dict], **cursor: object) -> Path:
    """A scraper output file holding ``items`` and, when given as ``cursor=...``, a cursor line."""
    scraper_output.write(path, items, **cursor)
    return path
