"""Text and URL clean-up shared by adapters (ingestion spec, user stories 34 and 36)."""

from __future__ import annotations

import html
from html.parser import HTMLParser
from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit

# Query parameters that only track the click, never select content.
_TRACKING_PREFIXES = ("utm_",)
_TRACKING_PARAMS = {
    "fbclid", "gclid", "gbraid", "wbraid", "dclid", "msclkid", "mc_cid", "mc_eid",
    "zarsrc", "_ga", "igshid",
    "xmt",  # Threads' share link
}


def canonical_url(url: str) -> str:
    """Lower-case scheme and host, no fragment, no tracking parameters."""
    parts = urlsplit(url.strip())
    pairs = parse_qsl(parts.query, keep_blank_values=True)
    kept = [
        (k, v)
        for k, v in pairs
        if k.lower() not in _TRACKING_PARAMS and not k.lower().startswith(_TRACKING_PREFIXES)
    ]
    # Re-encode only when something was dropped, so other queries keep their exact form.
    query = parts.query if len(kept) == len(pairs) else urlencode(kept)
    return urlunsplit((parts.scheme.lower(), parts.netloc.lower(), parts.path, query, ""))


def clean_text(text: str | None) -> str | None:
    """Plain text that may carry HTML entities (Thanh Niên titles: '&aacute;' still in
    the XML-decoded text): unescape once, then collapse whitespace."""
    if text is None:
        return None
    return collapse_whitespace(html.unescape(text))


def collapse_whitespace(text: str) -> str | None:
    """Single spaces (NBSP and U+202F count as whitespace), trimmed, no NUL (Postgres text
    cannot hold it and it carries no meaning); None when empty."""
    text = " ".join(text.replace("\x00", "").split())
    return text or None


def media_url_ok(url: str) -> bool:
    """Whether the envelope schema accepts this media URL (http(s), no whitespace)."""
    return url.startswith(("http://", "https://")) and not any(c.isspace() for c in url)


class _TextExtractor(HTMLParser):
    # Lists in feed descriptions are related-article links appended by the outlet
    # (SGGP), not part of the item.
    _SKIP = {"ul", "ol", "script", "style"}
    # Tags that separate words; inline tags (a, b, span...) do not.
    _BREAK = {
        "br", "p", "div", "li", "img", "table", "tr", "td", "th", "blockquote", "figure",
        "figcaption", "h1", "h2", "h3", "h4", "h5", "h6", "hr",
    } | _SKIP

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.parts: list[str] = []
        self.images: list[str] = []
        self._skip_depth = 0

    def handle_starttag(self, tag, attrs):
        if tag in self._SKIP:
            self._skip_depth += 1
        else:
            self._image(tag, attrs)
        self._break(tag)

    def handle_startendtag(self, tag, attrs):
        self._image(tag, attrs)
        self._break(tag)

    def _break(self, tag):
        if tag in self._BREAK:
            self.parts.append(" ")

    def _image(self, tag, attrs):
        src = dict(attrs).get("src") if tag == "img" and not self._skip_depth else None
        if src:
            self.images.append(src.strip())

    def handle_endtag(self, tag):
        if tag in self._SKIP and self._skip_depth:
            self._skip_depth -= 1
        self._break(tag)

    def handle_data(self, data):
        if not self._skip_depth:
            self.parts.append(data)


def html_fragment(markup: str | None) -> tuple[str | None, list[str]]:
    """Visible text of an HTML fragment (cleaned) and the image sources in it."""
    if not markup:
        return None, []
    parser = _TextExtractor()
    parser.feed(markup)
    parser.close()
    # The parser already decoded entities; decoding again would turn "&amp;lt;" into "<".
    return collapse_whitespace("".join(parser.parts)), parser.images
