"""Resolvers (docs/specs/context-requests.md, "The resolver catalog"): ingestion fetchers that
turn a request's targets into contexts of the item it is about.

Each resolver is declared here: what targets it accepts, what it produces, the platform
whose account pool it leases from (``None``: no account) and the pool it falls back to on
exit 3, and the program run in resolve mode. Its ``context`` entry in sources.yaml turns it on (``observe.ingest.registry``); cron
sync publishes the declarations with that setting as the catalog the pipeline reads
(``ingest.context_resolvers``) and runs one context job per enabled resolver
(``observe.ingest.context_job``).

Resolve mode (``<command> --resolve INPUT --output PATH [--credentials PATH]``) is the
scraper contract (exit codes, budget file, ``observe-warning:`` lines, no database access)
with an input file of requests instead of a source reference. Input, one JSON object per
line: ``{"request", "source_id", "external_id", "url", "targets"}``. Output, one JSON object
per line:

- ``{"item": <context item>, "request": <id>}``: a context found for the request;
- ``{"answer": <id>, "targets": [{"target", "result", "reason"}]}``: the request is done,
  each target ``found``, ``none``, ``gone``, ``private``, ``unsupported`` or ``failed``;
- ``{"defer": <id>, "reason"}``: the resolver stopped before trying it (its budget, its
  account): let go for a later run, no attempt counted.

A context item is generic, whatever the resolver: ``{"kind": "comment" | "article" | "post",
"id", "url", "title", "text", "published_at", "reactions"}`` (only ``kind`` and ``id`` and
one of title or text are required). It has no author: a commenter's name never comes in.
"""

from __future__ import annotations

import sys
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any

from observe.ingest.envelope import SCHEMA_VERSION
from observe.ingest.normalize import collapse_whitespace
from observe.ingest import urls

RESULTS = ("found", "none", "gone", "private", "unsupported", "failed")
KINDS = ("comment", "article", "post")


@dataclass(frozen=True)
class Resolver:
    id: str
    # [{"post": [platforms]}] and/or [{"url": {"hosts": [patterns], "except": [patterns]}}]
    accepts: tuple[dict[str, Any], ...]
    produces: tuple[str, ...]
    account_platform: str | None
    command: tuple[str, ...] = field(default=())
    # The pool a second attempt leases from when the first exits 3 (refused or blocked) or its
    # pool has nothing available (docs/specs/facebook-anonymous.md); None: one attempt.
    fallback_platform: str | None = None

    def pools(self) -> list[str | None]:
        """The pool of each attempt, in order; [None] for a resolver without an account."""
        if self.account_platform is None:
            return [None]
        return [self.account_platform] + ([self.fallback_platform] if self.fallback_platform else [])

    def catalog_row(self, enabled: bool) -> dict[str, Any]:
        return {
            "id": self.id,
            "accepts": list(self.accepts),
            "produces": list(self.produces),
            "account_platform": self.account_platform,
            "enabled": enabled,
        }


def python_module(name: str) -> tuple[str, ...]:
    """The command running a resolver module of this package with this interpreter."""
    return (sys.executable, "-m", f"observe.ingest.resolvers.{name}")


# Hosts whose pages aren't articles: social platforms, video and chat (their own resolvers).
_SOCIAL = ["*.facebook.com", "fb.watch", "*.tiktok.com", "*.youtube.com", "youtu.be", "*.instagram.com",
           "t.me", "*.zalo.me", "zalo.me", "*.x.com", "x.com", "*.twitter.com",
           # Logged out, a Threads page is a login wall; the Threads platform reads posts itself.
           "threads.com", "*.threads.com", "threads.net", "*.threads.net"]

# The declared resolvers.
RESOLVERS: dict[str, Resolver] = {
    # Logged out first, on the egress identity; an account when Facebook refuses the logged-out
    # read (docs/specs/facebook-anonymous.md).
    "facebook": Resolver(
        id="facebook",
        accepts=({"post": ["facebook_page", "facebook_group"]},
                 {"url": {"hosts": ["*.facebook.com", "facebook.com"], "except": []}}),
        produces=("comments", "post"),
        account_platform="facebook_anon",
        command=python_module("facebook"),
        fallback_platform="facebook_page",
    ),
    # Threads post links, logged out, on the egress identity every Threads job shares
    # (docs/research/threads-integration.md, T.6). Replies (a post target) come later, if the
    # trial shows they say where things are.
    "threads": Resolver(
        id="threads",
        accepts=({"url": {"hosts": ["www.threads.com", "threads.com", "threads.net", "*.threads.net"], "except": []}},),
        produces=("post",),
        account_platform="threads",
        command=python_module("threads"),
    ),
    "article": Resolver(
        id="article",
        accepts=({"url": {"hosts": ["*"], "except": _SOCIAL}},),
        produces=("article",),
        account_platform=None,
        command=python_module("article"),
    ),
}


@dataclass(frozen=True)
class Parent:
    """The item a request is about, as a context of it needs it."""

    source_id: str
    external_id: str
    url: str


def adapt_context(raw: object, parent: Parent, fetched_at: datetime) -> dict[str, Any]:
    """A context item as an envelope (without ``payload``) under its parent. Raises
    ValueError when the item is unusable."""
    if not isinstance(raw, dict):
        raise ValueError("a context item must be a JSON object")
    kind = raw.get("kind")
    if kind not in KINDS:
        raise ValueError(f"context kind must be one of {', '.join(KINDS)}, got {kind!r}")
    item_id = raw.get("id")
    if not isinstance(item_id, str) or not item_id.strip():
        raise ValueError("a context item needs an id")
    title = collapse_whitespace(raw["title"]) if isinstance(raw.get("title"), str) else None
    text = collapse_whitespace(raw["text"]) if isinstance(raw.get("text"), str) else None
    if title is None and text is None:
        raise ValueError(f"context {item_id} has no text")
    url = urls.normalize(raw.get("url") if isinstance(raw.get("url"), str) else None) or parent.url
    published = _time(raw.get("published_at"))
    reactions = raw.get("reactions")
    engagement = {"reactions": reactions} if isinstance(reactions, int) and not isinstance(reactions, bool) and reactions >= 0 else {}
    return {
        "schema_version": SCHEMA_VERSION,
        "source_id": parent.source_id,
        "item_kind": kind,
        # In the parent's own id space, so a context never collides with an item of the
        # source (an RSS item's id is its article's URL, which its context also is).
        "external_id": f"context:{parent.external_id}:{item_id.strip()}",
        "parent_external_id": parent.external_id,
        "url": url,
        "title": title,
        "text": text,
        "published_at": _utc_text(published or fetched_at),
        "published_at_estimated": published is None,
        # Never a private person's name: commenters stay anonymous, articles unlabelled.
        "author_label": None,
        "engagement": engagement,
        "media_urls": [],
        "fetched_at": _utc_text(fetched_at),
    }


def _time(value: object) -> datetime | None:
    if not isinstance(value, str):
        return None
    try:
        moment = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None
    return moment if moment.tzinfo else None


def _utc_text(moment: datetime) -> str:
    return moment.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")
