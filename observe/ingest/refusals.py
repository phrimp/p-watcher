"""Refusals of a logged-out read (docs/specs/facebook-anonymous.md): what a scraper or resolver
reading on an egress identity says when the platform won't serve it, and what the job does with it.

A refusal exits 3 and prints one stderr line

    observe-warning: <who>: anonymous read refused (<kind>): <the platform's own words>

The job falls back to an account on any exit 3. What it reports to the egress identity's pool
depends on the kind (decided 2026-11-28, pending the user's confirmation):

- address-level kinds (``ADDRESS_KINDS``): the platform limits or walls the address, so every
  logged-out read through it would fail: ``rate_limited``, the egress cools;
- page-specific kinds (``PAGE_KINDS``): this page or post isn't served logged out, others may
  be: ``ok``, the egress stays usable for the next source.

An exit 3 without a warning line, or with an unknown kind, counts as address-level: the safe side.
"""

from __future__ import annotations

import re

REFUSAL_WARNING = "anonymous read refused"

ADDRESS_KINDS = ("rate_limit", "http_429", "checkpoint", "login_wall", "blocked", "request_refused",
                 "login_required")
# timeline_ended: the timeline stopped before the stored posts; empty: no post at all;
# budget_spent: the lease's budget ran out before anything was read; post_login_required: the
# resolver's one post needs a login.
PAGE_KINDS = ("timeline_ended", "empty", "budget_spent", "post_login_required")

_KIND = re.compile(re.escape(REFUSAL_WARNING) + r" \((\w+)\)")


def warning(who: str, kind: str, detail: str, then: str) -> str:
    """The refusal's stderr line."""
    return f"observe-warning: {who}: {REFUSAL_WARNING} ({kind}): {detail}; {then}"


def kinds_in(text: str) -> list[str]:
    """The refusal kinds named in ``text`` (stderr lines, or an error that quotes them)."""
    return _KIND.findall(text or "")


def cools_pool(text: str) -> bool:
    """Whether an exit 3 whose stderr is ``text`` should cool the pool: unless every refusal it
    names is page-specific."""
    kinds = kinds_in(text)
    return not kinds or any(kind not in PAGE_KINDS for kind in kinds)
