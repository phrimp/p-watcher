"""The scraper output file: what a scraper writes and the ingest runner reads.

Scraper contract: docs/specs/ingestion.md, "Scraper contract" and "Scraper output
file". The file is JSON Lines, UTF-8, one JSON object per
line ('\\n'-terminated; blank lines are ignored). Each line is exactly one of:

    {"item": <raw item>}       one raw item, in the platform's own format
    {"cursor": "<string>"}     the next cursor for this source
    {"cursor": null}           clear the stored cursor

- ``<raw item>`` is any JSON value; its shape belongs to the platform's parser (for
  ``rss``: ``{"xml": "<item>...</item>"}``, see ``observe.ingest.platforms.rss``).
  It is stored verbatim as the envelope's ``payload``, so replay can re-parse it.
- At most one cursor line, anywhere in the file (scrapers usually write it last).
  No cursor line means "keep the stored cursor".
- Write items as they arrive and flush: when a scraper is killed (timeout) or exits
  non-zero, every complete line is still ingested (a ``partial`` run). A truncated or
  otherwise unreadable line becomes an ingest error and the rest of the file is kept.
- An empty file is valid: no items, cursor unchanged.
"""

from __future__ import annotations

import json
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

_KEEP = object()


class ScraperOutputError(RuntimeError):
    """The output file as a whole cannot be read (missing, not UTF-8, two cursors)."""


@dataclass(frozen=True)
class RawItem:
    value: Any
    line: str  # the line as written, for ingest_errors


@dataclass(frozen=True)
class BadLine:
    line: str
    reason: str


@dataclass
class ScraperOutput:
    entries: list[RawItem | BadLine] = field(default_factory=list)
    has_cursor: bool = False
    cursor: str | None = None


def write(path: Path, items: Iterable[Any], cursor: Any = _KEEP) -> None:
    """Write a scraper output file (used by the Python scraper programs)."""
    with path.open("w", encoding="utf-8") as out:
        for item in items:
            out.write(json.dumps({"item": item}, ensure_ascii=False) + "\n")
        if cursor is not _KEEP:
            if cursor is not None and not isinstance(cursor, str):
                raise TypeError(f"cursor must be a string or None, got {type(cursor).__name__}")
            out.write(json.dumps({"cursor": cursor}, ensure_ascii=False) + "\n")


def read(path: Path) -> ScraperOutput:
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise ScraperOutputError(f"cannot read scraper output {path}: {exc}") from exc

    output = ScraperOutput()
    # Split on '\n' only: str.splitlines() would also split on U+2028 etc., which
    # JSON allows unescaped inside strings.
    for number, line in enumerate(text.split("\n"), start=1):
        line = line.removesuffix("\r")
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError as exc:
            output.entries.append(BadLine(line, f"line {number}: not valid JSON: {exc}"))
            continue
        if isinstance(obj, dict) and set(obj) == {"item"}:
            output.entries.append(RawItem(obj["item"], line))
        elif isinstance(obj, dict) and set(obj) == {"cursor"}:
            cursor = obj["cursor"]
            if output.has_cursor:
                raise ScraperOutputError(f"{path}: line {number}: second cursor line")
            if cursor is not None and not isinstance(cursor, str):
                raise ScraperOutputError(f"{path}: line {number}: cursor must be a string or null")
            output.has_cursor, output.cursor = True, cursor
        else:
            output.entries.append(
                BadLine(line, f'line {number}: expected {{"item": ...}} or {{"cursor": ...}}')
            )
    return output
