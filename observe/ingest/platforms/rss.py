"""RSS platform: feed splitting (scraper side), parser and adapter.

Raw item (one line of scraper output): ``{"xml": "<item>...</item>"}``, the feed's
``<item>`` element serialized on its own (namespace declarations included), so it
parses without the rest of the feed. ``split_feed`` produces these from a feed body;
the RSS scraper program writes them with ``observe.ingest.scraper_output.write``.

Feed quirks handled (corpus/manifest.yaml has the recordings):
- Tuổi Trẻ: '11/6/2026 10:44:00 AM' (US order, 12-hour clock, U+202F, no zone).
- Thanh Niên: HTML entities left in titles after XML decoding; two-digit years ('06 Nov 26').
- NLĐ: zone written '+07'. SGGP: zone written '+07:00'.
- Dates without a zone are Vietnam time.
- SGGP: related-article lists appended to the description; '&nbsp;' left in text.
- Tuổi Trẻ's <author> is a journalist's name: never stored (author_label comes from
  the source's registry label).
"""

from __future__ import annotations

import re
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
from zoneinfo import ZoneInfo

from observe.ingest.envelope import SCHEMA_VERSION
from observe.ingest.normalize import canonical_url, clean_text, html_fragment, media_url_ok
from observe.ingest import urls
from observe.ingest.platforms import ParseError, Skip
from observe.ingest.registry import Source

VIETNAM = ZoneInfo("Asia/Ho_Chi_Minh")


class FeedError(ValueError):
    """The fetched body is not an RSS feed (the scraper exits 4: source unavailable)."""


def split_feed(body: bytes) -> list[dict]:
    """A feed body into raw items, in feed order. Raises FeedError if it is not RSS."""
    if not body.strip():
        raise FeedError("empty response body")
    try:
        root = ET.fromstring(body)
    except ET.ParseError as exc:
        raise FeedError(f"response is not well-formed XML: {exc}") from exc
    if root.tag != "rss" or root.find("channel") is None:
        raise FeedError(f"response is not an RSS 2.0 feed (root element <{root.tag}>)")
    items = []
    for item in root.iter("item"):
        item.tail = None  # tostring() would include the whitespace after the element
        items.append({"xml": ET.tostring(item, encoding="unicode")})
    return items


@dataclass(frozen=True)
class RssItem:
    title: str | None
    link: str | None
    guid: str | None
    description: str | None
    pub_date: str | None
    enclosure_urls: tuple[str, ...]


def parse(raw: object) -> list[RssItem]:
    if not isinstance(raw, dict) or not isinstance(raw.get("xml"), str):
        raise ParseError('rss raw item must be {"xml": "<item>...</item>"}')
    try:
        item = ET.fromstring(raw["xml"])
    except ET.ParseError as exc:
        raise ParseError(f"rss item is not well-formed XML: {exc}") from exc
    if item.tag != "item":
        raise ParseError(f"expected an <item> element, got <{item.tag}>")
    return [
        RssItem(
            title=item.findtext("title"),
            link=item.findtext("link"),
            guid=item.findtext("guid"),
            description=item.findtext("description"),
            pub_date=item.findtext("pubDate"),
            enclosure_urls=tuple(
                e.get("url", "").strip() for e in item.findall("enclosure") if e.get("url")
            ),
        )
    ]


def offers(record: RssItem, source: Source) -> list[dict]:
    """Context offers (docs/specs/context-requests.md): the article behind the item, which
    the feed only summarizes."""
    link = (record.link or "").strip() or None
    guid = (record.guid or "").strip() or None
    if link is None and guid is not None and guid.startswith(("http://", "https://")):
        link = guid
    url = urls.normalize(link)
    return [{"target": {"url": url}, "produces": "article"}] if url else []


def adapt(record: RssItem, source: Source, fetched_at: datetime) -> dict | Skip:
    link = (record.link or "").strip() or None
    guid = (record.guid or "").strip() or None
    if link is None and guid is not None and guid.startswith(("http://", "https://")):
        link = guid
    if link is None:
        return Skip("rss item has no <link>")
    url = canonical_url(link)
    external_id = canonical_url(guid) if guid and guid.startswith(("http://", "https://")) else (guid or url)

    title = clean_text(record.title)
    text, images = html_fragment(record.description)
    if title is None and text is None:
        return Skip("rss item has neither title nor description text")

    published = parse_pub_date(record.pub_date)
    media = list(dict.fromkeys([*record.enclosure_urls, *images]))
    return {
        "schema_version": SCHEMA_VERSION,
        "source_id": source.id,
        "item_kind": "post",
        "external_id": external_id,
        "parent_external_id": None,
        "url": url,
        "title": title,
        "text": text,
        "published_at": _utc_text(published or fetched_at),
        "published_at_estimated": published is None,
        "author_label": source.label,
        "engagement": {},
        "media_urls": [m for m in media if media_url_ok(m)],
        "fetched_at": _utc_text(fetched_at),
    }


_US_DATE = re.compile(r"^\d{1,2}/\d{1,2}/\d{4} \d{1,2}:\d{2}:\d{2} [AP]M$")
# '+07' and '+07:00' at the end: email.utils reads '+07' as 7 minutes and rejects '+07:00'.
_SHORT_ZONE = re.compile(r"([+-])(\d{2})(?::?(\d{2}))?$")


def parse_pub_date(raw: str | None) -> datetime | None:
    """A feed's pubDate as an aware datetime, or None when it cannot be read."""
    if not raw:
        return None
    text = " ".join(raw.replace(" ", " ").split())
    if _US_DATE.match(text):
        try:
            parsed = datetime.strptime(text, "%m/%d/%Y %I:%M:%S %p")
        except ValueError:  # right shape, impossible values: same as any unreadable date
            return None
    else:
        text = _SHORT_ZONE.sub(lambda m: f"{m[1]}{m[2]}{m[3] or '00'}", text)
        try:
            parsed = parsedate_to_datetime(text)
        except (TypeError, ValueError):
            return None
    # No zone: Vietnamese outlets publish Vietnam time.
    return parsed if parsed.tzinfo else parsed.replace(tzinfo=VIETNAM)


def _utc_text(moment: datetime) -> str:
    return moment.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")
