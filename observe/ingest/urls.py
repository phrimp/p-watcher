"""Target URLs (docs/specs/context-requests.md, "Targets"): one form per page, so a link a
platform offers and the same link found in a text are one target. The pipeline's
``urls::normalize`` follows the same rules; both are tested on
``tests/cases/urls.yaml``.

- http(s) with a host only; anything else is no target (``None``);
- scheme and host in lower case, default ports dropped, fragments and tracking parameters
  removed (``observe.ingest.normalize.canonical_url``);
- Facebook's outbound redirect (``l.facebook.com/l.php?u=``) unwrapped;
- Facebook's hosts (web., m., bare) as https://www.facebook.com;
- Threads' outbound redirect (``l.threads.com/?u=``, also on threads.net) unwrapped;
- Threads' hosts (threads.net, bare) as https://www.threads.com.

``produces(url)`` says what a normalized link is a target for: a post (Facebook, or a Threads
post link) or an article; the pipeline's ``context::link_produces`` follows the same rule.
"""

from __future__ import annotations

import re

from urllib.parse import parse_qs, urlsplit, urlunsplit

from observe.ingest.normalize import canonical_url

_FACEBOOK_HOSTS = {"facebook.com", "www.facebook.com", "web.facebook.com", "m.facebook.com", "mbasic.facebook.com"}
_REDIRECT_HOSTS = {"l.facebook.com", "lm.facebook.com"}
_THREADS_HOSTS = {"threads.com", "www.threads.com", "threads.net", "www.threads.net"}
_THREADS_REDIRECT_HOSTS = {"l.threads.com", "l.threads.net"}
_DEFAULT_PORTS = {"http": 80, "https": 443}


_THREADS_POST = re.compile(r"^https://www\.threads\.com/(t/[^/?#]+|@[^/?#]+/post/[^/?#]+)")


def produces(url: str) -> str:
    """What a normalized link is a target for: ``post`` for a Facebook page or a Threads post
    (their resolvers read them), ``article`` for any other page. A Threads profile or tag link is
    an ``article`` no resolver takes (the article resolver skips Threads pages)."""
    if url.startswith("https://www.facebook.com/") or _THREADS_POST.match(url):
        return "post"
    return "article"


def normalize(url: str | None, _depth: int = 0) -> str | None:
    if not url:
        return None
    try:
        parts = urlsplit(url.strip())
        port = parts.port
    except ValueError:  # an unreadable port or address: not a target
        return None
    scheme = parts.scheme.lower()
    host = (parts.hostname or "").lower()
    if scheme not in _DEFAULT_PORTS or not host:
        return None
    redirect = (host in _REDIRECT_HOSTS and parts.path == "/l.php") or (
        host in _THREADS_REDIRECT_HOSTS and parts.path in ("", "/")
    )
    if redirect and _depth == 0:
        target = parse_qs(parts.query).get("u")
        return normalize(target[0], 1) if target else None
    if host in _FACEBOOK_HOSTS:
        scheme, host = "https", "www.facebook.com"
    elif host in _THREADS_HOSTS:
        scheme, host = "https", "www.threads.com"
    elif port is not None and port != _DEFAULT_PORTS[scheme]:
        host = f"{host}:{port}"
    # A site with no path is its root page: "/" (as the pipeline's URL parser writes it).
    return canonical_url(urlunsplit((scheme, host, parts.path or "/", parts.query, "")))
