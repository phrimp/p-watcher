"""facebook_page platform: parser and adapter for posts read from a page's timeline.

Raw item (one line of scraper output): one timeline post as facebook-gql-scraper's
``Profile.get_posts()`` returns it (the ``Post`` model's data), without its ``author``
block (the author of a page's timeline post is the page; ingest takes the page name
from the source's registry label, never from the item)::

    {
      "id": "1473668871635646",               # required, the post id
      "creation_time": 1793862051,            # epoch seconds, or null
      "url": "https://web.facebook.com/...",  # or null
      "title": "...", "text": "...",          # each a string or null
      "attachments": [{"type": "genericMediaExtLink", "web_link": ...}, ...],  # optional
      "media_posts": [{"media": {"type": "photo", "image_url": ...}, ...}],     # optional
      "share_count": 3, "comments_count": 12, "reaction_count": 140,           # optional
      "feedback_id": "...", "type": "post"                                     # optional
    }

Since library commit afe9492 (2026-11-11) the post is the library's pydantic model dumped
(aee8650, pinned 2026-11-25, only drops videos' play_count, which isn't read):
photos and videos moved from ``attachments`` to ``media_posts`` (each with its ``media``),
reactions are one ``reaction_count``, and a timeline entry may be a ``media_post`` (its own
``media``). Payloads stored before carry ``reactions: {"total", "breakdown"}`` and photos in
``attachments``; both shapes are read, so replay works over history.

Only ``id`` is required: the recorded corpus captures carry ``id``, ``creation_time``,
``url``, ``title`` and ``text`` only (tests/ingest/facebook_captures.py).

Envelope mapping:
- ``external_id`` is the post id; ``url`` is the post's URL on www.facebook.com (the
  library reports web.facebook.com), or ``https://www.facebook.com/<id>`` when missing.
- ``title`` is the link-share headline the library calls title, ``text`` the post text;
  both whitespace-normalized (Facebook text is plain, not HTML).
- ``engagement``: reactions ← reaction_count (older payloads: reactions.total), comments ← comments_count,
  shares ← share_count; a missing or unreadable count is left out. Facebook timelines
  expose no view count.
- ``media_urls``: photo and generic-media images, video thumbnails, sticker images, from
  ``attachments``, ``media_posts`` and a media post's own ``media``.
- ``author_label`` is the source's label (null when the source has none).
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
from urllib.parse import urlsplit, urlunsplit

from observe.ingest.envelope import SCHEMA_VERSION
from observe.ingest import urls
from observe.ingest.normalize import canonical_url, collapse_whitespace, media_url_ok
from observe.ingest.platforms import ParseError, Skip
from observe.ingest.registry import Source

# Hosts Facebook serves the same post from; www is the canonical one.
_FACEBOOK_HOSTS = {"facebook.com", "www.facebook.com", "web.facebook.com", "m.facebook.com"}
_MEDIA_KEYS = ("image_url", "thumbnail_image_url")


@dataclass(frozen=True)
class PagePost:
    id: str
    creation_time: int | None
    url: str | None
    title: str | None
    text: str | None
    engagement: dict[str, int] = field(default_factory=dict)
    media_urls: tuple[str, ...] = ()
    # Links the post shares (attachments' web_link), as found.
    links: tuple[str, ...] = ()


def raw_item(post_data: dict) -> dict:
    """The raw item the scraper writes for one timeline post's data (the library's
    ``Post`` data dict): everything except the ``author`` blocks (the post's and its media
    posts')."""
    item = {k: v for k, v in post_data.items() if k != "author"}
    media_posts = item.get("media_posts")
    if isinstance(media_posts, list):
        item["media_posts"] = [
            {k: v for k, v in mp.items() if k != "author"} if isinstance(mp, dict) else mp for mp in media_posts
        ]
    return item


def parse(raw: object) -> list[PagePost]:
    if not isinstance(raw, dict):
        raise ParseError("facebook_page raw item must be a JSON object (one timeline post)")
    post_id = raw.get("id")
    if not isinstance(post_id, str) or not post_id.strip():
        raise ParseError("facebook_page raw item has no post id")
    creation_time = raw.get("creation_time")
    if creation_time is not None and (isinstance(creation_time, bool) or not isinstance(creation_time, int)):
        raise ParseError(f"facebook_page post {post_id}: creation_time must be epoch seconds, got {creation_time!r}")
    for name in ("url", "title", "text"):
        if raw.get(name) is not None and not isinstance(raw[name], str):
            raise ParseError(f"facebook_page post {post_id}: {name} must be a string or null")

    reactions = raw.get("reactions")
    counts = {
        "reactions": reactions.get("total") if isinstance(reactions, dict) else raw.get("reaction_count"),
        "comments": raw.get("comments_count"),
        "shares": raw.get("share_count"),
    }
    engagement = {k: n for k, v in counts.items() if (n := _count(v)) is not None}
    return [
        PagePost(
            id=post_id.strip(),
            creation_time=creation_time,
            url=raw.get("url"),
            title=raw.get("title"),
            text=raw.get("text"),
            engagement=engagement,
            media_urls=_media(_media_entries(raw)),
            links=_links(raw.get("attachments")),
        )
    ]


def offers(record: PagePost, source: Source) -> list[dict]:
    """Context offers (docs/specs/context-requests.md): the post's comments when it has any
    (with their count as the hint), each article it shares, and each Facebook post it shares."""
    found: list[dict] = []
    comments = record.engagement.get("comments", 0)
    if comments >= 1:
        post = {"platform": source.platform, "external_id": record.id, "url": post_url(record.url, record.id)}
        found.append({"target": {"post": post}, "produces": "comments", "hint": {"comments": comments}})
    for link in record.links:
        url = urls.normalize(link)
        if url:
            # A shared Facebook or Threads post is a post to read; any other link an article.
            found.append({"target": {"url": url}, "produces": urls.produces(url)})
    return found


def _links(attachments: object) -> tuple[str, ...]:
    if not isinstance(attachments, list):
        return ()
    found = [
        a["web_link"] for a in attachments
        if isinstance(a, dict) and isinstance(a.get("web_link"), str) and a["web_link"].strip()
    ]
    return tuple(dict.fromkeys(found))


def adapt(record: PagePost, source: Source, fetched_at: datetime) -> dict | Skip:
    title = collapse_whitespace(record.title) if record.title else None
    text = collapse_whitespace(record.text) if record.text else None
    if title is None and text is None:
        # Photo- or video-only posts: nothing the pipeline can read.
        return Skip(f"facebook post {record.id} has no text", nothing_to_read=True)
    published = (
        datetime.fromtimestamp(record.creation_time, tz=timezone.utc)
        if record.creation_time is not None
        else None
    )
    return {
        "schema_version": SCHEMA_VERSION,
        "source_id": source.id,
        "item_kind": "post",
        "external_id": record.id,
        "parent_external_id": None,
        "url": post_url(record.url, record.id),
        "title": title,
        "text": text,
        "published_at": _utc_text(published or fetched_at),
        "published_at_estimated": published is None,
        "author_label": source.label,
        "engagement": dict(record.engagement),
        "media_urls": list(record.media_urls),
        "fetched_at": _utc_text(fetched_at),
    }


def post_url(url: str | None, post_id: str) -> str:
    """The post's canonical URL: on www.facebook.com, without tracking parameters."""
    if not url or not url.strip().startswith(("http://", "https://")):
        return f"https://www.facebook.com/{post_id}"
    parts = urlsplit(canonical_url(url))
    if parts.netloc in _FACEBOOK_HOSTS:
        parts = parts._replace(scheme="https", netloc="www.facebook.com")
    return urlunsplit(parts)


def _count(value: object) -> int | None:
    # The library types reactions.total as a string in places; accept digit strings.
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value if value >= 0 else None
    if isinstance(value, str) and value.strip().isdigit():
        return int(value.strip())
    return None


def _media_entries(raw: dict) -> list:
    """Every attachment and media entry of a post, in either payload shape."""
    entries: list = []
    for key in ("attachments", "media_posts"):
        value = raw.get(key)
        if isinstance(value, list):
            entries.extend(value)
    entries.append(raw.get("media"))
    # A media post's own media sits under "media" (a photo or video).
    return [e.get("media") if isinstance(e, dict) and isinstance(e.get("media"), dict) else e for e in entries]


def _media(attachments: object) -> tuple[str, ...]:
    if not isinstance(attachments, list):
        return ()
    urls = []
    for attachment in attachments:
        if not isinstance(attachment, dict):
            continue  # the library maps unknown attachment types to null
        for key in _MEDIA_KEYS:
            value = attachment.get(key)
            if isinstance(value, str) and media_url_ok(value):
                urls.append(value)
    return tuple(dict.fromkeys(urls))


def _utc_text(moment: datetime) -> str:
    return moment.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")
