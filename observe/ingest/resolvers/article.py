"""The ``article`` resolver (docs/specs/context-requests.md, slice C.2): a web page's main
text for each ``url`` target that produces an article.

Run in resolve mode (the scraper contract with an input file of requests; see
``observe.ingest.resolvers``): for each request and each of its article targets, an HTTP GET
with the RSS scraper's user agent and limits, the page's main text extracted, and one
context item (``kind: article``). Results per target:

- ``found``: the article (its text capped at ``MAX_CHARS``);
- ``gone``: HTTP 404 or 410;
- ``none``: a page with no article text (fewer than ``MIN_CHARS`` characters);
- ``unsupported``: not an HTML page;
- ``failed``: a network error, a timeout (``FETCH_SECONDS`` in all), HTTP 403/429 or 5xx
  (tried again on a later run);
- ``unsupported`` also for a link that isn't a valid URL, or whose host is a private,
  loopback or link-local address (also after a redirect): the resolver fetches the public
  web only.

Extraction (``extract``), chosen on recorded pages from each outlet (corpus ``articles/``):
the element whose direct ``<p>`` children hold the most text is the article body; scripts,
styles, figures and their captions, navigation, headers, footers and forms are skipped; a
short last paragraph (under ``BYLINE_CHARS``: a journalist's byline, a source credit) is
dropped. The title is og:title (else the first h1 outside skipped parts), the time
article:published_time when present. A page's charset comes from its HTTP header, else its
``<meta charset>``, else UTF-8. (No extraction library: this method gave each outlet's
article on the recordings, with no new dependency.)
"""

from __future__ import annotations

import argparse
import ipaddress
import json
import re
import socket
import sys
import time
from datetime import datetime
from html.parser import HTMLParser
from pathlib import Path

import httpx

from observe.ingest.scrapers.rss import TIMEOUT_SECONDS, USER_AGENT

MAX_CHARS = 20_000
MIN_CHARS = 200
MAX_BYTES = 5_000_000
BYLINE_CHARS = 40
FETCH_SECONDS = 45.0
# Tests serve pages from 127.0.0.1; live, private addresses are refused.
ALLOW_PRIVATE_ADDRESSES = False
_META_CHARSET = re.compile(rb"""<meta[^>]+charset=["']?([A-Za-z0-9_-]+)""", re.I)

_VOID = {"br", "img", "hr", "meta", "link", "input", "source", "wbr", "area", "base", "col", "embed", "param", "track"}
_SKIP = {"script", "style", "noscript", "figcaption", "figure", "template", "svg", "button", "nav", "aside",
         "footer", "header", "form"}


class _Page(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.stack: list[tuple[str, int]] = []
        self.count = 0
        self.skipping = 0
        self.paragraph: tuple[int, list[str]] | None = None
        self.paragraphs: list[tuple[int, str]] = []
        self.meta: dict[str, str] = {}
        self.h1: list[str] | None = None
        self.in_h1 = False

    def _close_paragraph(self) -> None:
        if self.paragraph is not None:
            text = " ".join("".join(self.paragraph[1]).split())
            if text:
                self.paragraphs.append((self.paragraph[0], text))
            self.paragraph = None

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        values = {k: v for k, v in attrs if v is not None}
        if tag == "meta":
            key = values.get("property") or values.get("name") or values.get("itemprop")
            if key and values.get("content"):
                self.meta.setdefault(key, values["content"])
        if tag in _VOID:
            return
        if tag == "p" and any(t == "p" for t, _ in self.stack):
            # HTML has no nested paragraphs: a <p> ends the one still open, as browsers do.
            self.handle_endtag("p")
        self.count += 1
        self.stack.append((tag, self.count))
        if tag in _SKIP:
            self.skipping += 1
        if tag == "h1" and self.h1 is None and not self.skipping:
            self.h1 = []
            self.in_h1 = True
        if tag == "p" and not self.skipping:
            parent = self.stack[-2][1] if len(self.stack) > 1 else 0
            self.paragraph = (parent, [])

    def handle_endtag(self, tag: str) -> None:
        if tag in _VOID or not any(t == tag for t, _ in self.stack):
            return  # a stray end tag: nothing it could close
        while self.stack:
            open_tag, _ = self.stack.pop()
            if open_tag in _SKIP:
                self.skipping -= 1
            if open_tag == "h1":
                self.in_h1 = False
            if open_tag == "p":
                self._close_paragraph()
            if open_tag == tag:
                break

    def handle_data(self, data: str) -> None:
        if self.in_h1 and self.h1 is not None:
            self.h1.append(data)
        if self.paragraph is not None and not self.skipping:
            self.paragraph[1].append(data)


def extract(html: str) -> tuple[str | None, str, str | None]:
    """A page's (title, main text, published time as written or None)."""
    page = _Page()
    page.feed(html)
    page.close()
    page._close_paragraph()
    blocks: dict[int, list[str]] = {}
    for parent, text in page.paragraphs:
        blocks.setdefault(parent, []).append(text)
    body = max(blocks.values(), key=lambda texts: sum(len(t) for t in texts), default=[])
    while body and len(body[-1]) < BYLINE_CHARS:
        body = body[:-1]
    title = page.meta.get("og:title") or (" ".join("".join(page.h1).split()) if page.h1 else None) or None
    published = page.meta.get("article:published_time") or page.meta.get("datePublished")
    return title, "\n".join(body), published


def _published(value: str | None) -> str | None:
    """An ISO time with a zone (``+0700`` read as ``+07:00``), or None."""
    if not value:
        return None
    text = value.strip()
    if len(text) > 5 and text[-5] in "+-" and text[-4:].isdigit():
        text = f"{text[:-2]}:{text[-2:]}"
    try:
        moment = datetime.fromisoformat(text.replace("Z", "+00:00"))
    except ValueError:
        return None
    return moment.isoformat() if moment.tzinfo else None


def _public(host: str | None) -> bool:
    """Whether every address the host has is a public one."""
    if ALLOW_PRIVATE_ADDRESSES:
        return True
    if not host:
        return False
    try:
        infos = socket.getaddrinfo(host, None)
    except (socket.gaierror, UnicodeError):
        return False
    for info in infos:
        try:
            address = ipaddress.ip_address(info[4][0])
        except ValueError:  # an address that doesn't read: not one we can call public
            return False
        if not address.is_global:
            return False
    return True


def _declared_length(value: str | None) -> int | None:
    """A Content-Length header as a number, or None when absent or unreadable (the body is
    then measured as it comes)."""
    try:
        return int(value) if value else None
    except ValueError:
        return None


class _NotPublic(Exception):
    pass


def _check_host(request: httpx.Request) -> None:
    # Every request, redirects included: the public web only.
    if not _public(request.url.host):
        raise _NotPublic(f"{request.url.host} is not a public address")


def resolve_target(client: httpx.Client, url: str) -> tuple[str, str, dict | None]:
    """(result, reason, context item or None) for one article target. Never raises: any
    trouble is this target's result."""
    started = time.monotonic()
    try:
        with client.stream("GET", url) as response:
            if response.status_code in (404, 410):
                return "gone", f"HTTP {response.status_code}", None
            if response.status_code in (403, 429) or response.status_code >= 500:
                return "failed", f"HTTP {response.status_code}", None
            if not response.is_success:
                return "none", f"HTTP {response.status_code}", None
            if "html" not in response.headers.get("content-type", "text/html").lower():
                return "unsupported", f"not a web page: {response.headers.get('content-type')}", None
            if (_declared_length(response.headers.get("content-length")) or 0) > MAX_BYTES:
                return "unsupported", f"page larger than {MAX_BYTES} bytes", None
            body = bytearray()
            for chunk in response.iter_bytes():
                body.extend(chunk)
                if len(body) > MAX_BYTES:
                    return "unsupported", f"page larger than {MAX_BYTES} bytes", None
                if time.monotonic() - started > FETCH_SECONDS:
                    return "failed", f"slower than {FETCH_SECONDS:g}s", None
            final_url = str(response.url)
            header_charset = response.charset_encoding
    except _NotPublic as exc:
        return "unsupported", str(exc), None
    except (httpx.HTTPError, httpx.InvalidURL) as exc:
        return "failed" if isinstance(exc, httpx.TransportError) else "unsupported", f"{type(exc).__name__}: {exc}", None
    encoding = header_charset or _meta_charset(bytes(body[:4096])) or "utf-8"
    try:
        html = bytes(body).decode(encoding, errors="replace")
    except LookupError:  # a charset Python doesn't know: read it as UTF-8
        html = bytes(body).decode("utf-8", errors="replace")
    title, text, published = extract(html)
    if len(text) < MIN_CHARS:
        return "none", f"no article text ({len(text)} characters)", None
    item = {"kind": "article", "id": url, "url": final_url, "title": title, "text": text[:MAX_CHARS],
            "published_at": _published(published)}
    return "found", "", item


def _meta_charset(head: bytes) -> str | None:
    match = _META_CHARSET.search(head)
    return match.group(1).decode("ascii") if match else None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="observe-resolver-article")
    parser.add_argument("--resolve", required=True, type=Path, help="the requests (JSON lines)")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--credentials", help="ignored: articles need no login")
    args = parser.parse_args(argv)
    requests = [json.loads(line) for line in args.resolve.read_text(encoding="utf-8").splitlines() if line.strip()]
    headers = {"User-Agent": USER_AGENT}
    with httpx.Client(headers=headers, timeout=TIMEOUT_SECONDS, follow_redirects=True,
                      event_hooks={"request": [_check_host]}) as client, \
            args.output.open("w", encoding="utf-8") as out:
        for request in requests:
            results = []
            for offer in request["targets"]:
                url = offer.get("target", {}).get("url")
                if offer.get("produces") != "article" or not url:
                    results.append({"target": offer.get("target"), "result": "unsupported",
                                    "reason": "the article resolver reads web pages only"})
                    continue
                result, reason, item = resolve_target(client, url)
                if item is not None:
                    out.write(json.dumps({"item": item, "request": request["request"]}, ensure_ascii=False) + "\n")
                results.append({"target": offer["target"], "result": result, "reason": reason})
            out.write(json.dumps({"answer": request["request"], "targets": results}, ensure_ascii=False) + "\n")
            out.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
