"""Platform modules: one parser + adapter per platform (ingestion spec, "Platform modules").

Each platform module provides:

- ``parse(raw_item) -> list[record]``: one raw item (a line of scraper output) into
  platform records. Raises ``ParseError`` when the raw item is unreadable.
- ``adapt(record, source, fetched_at) -> dict | Skip``: a record into an envelope
  (every field except ``payload``, which the ingest runner sets to the raw item), or a
  ``Skip`` with the reason the record cannot become an envelope.
"""

from __future__ import annotations

import importlib
from dataclasses import dataclass
from types import ModuleType


class ParseError(ValueError):
    """A raw item the platform's parser cannot read."""


@dataclass(frozen=True)
class Skip:
    reason: str
    # The item is fine, it just has nothing for the pipeline (a photo-only post). Otherwise
    # the record is unusable, and a run where every record is unusable is a failed run.
    nothing_to_read: bool = False


class UnknownPlatform(LookupError):
    pass


_MODULES = {
    "rss": "observe.ingest.platforms.rss",
    "facebook_page": "observe.ingest.platforms.facebook_page",
    "threads_user": "observe.ingest.platforms.threads_post",
    "threads_search": "observe.ingest.platforms.threads_post",
    "threads_trending": "observe.ingest.platforms.threads_post",
}


def get(platform: str) -> ModuleType:
    try:
        name = _MODULES[platform]
    except KeyError:
        raise UnknownPlatform(
            f"no parser/adapter for platform {platform!r} (have: {', '.join(sorted(_MODULES))})"
        ) from None
    return importlib.import_module(name)
