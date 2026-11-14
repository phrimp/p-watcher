"""Threads platforms (``threads_user``; later ``threads_search``, ``threads_feed``): parser and
adapter for threads read logged out through the vendored scraper
(observe/ingest/vendor/threads_scraper, docs/research/threads-integration.md B.6).

Raw item (one line of scraper output): one thread, as ``raw_item`` reduces the vendored
parser's ``parsers.thread``. A thread is a root post and its author's own continuations (a
"self-thread"), and is stored as one item::

    {
      "id": "3987048990160038468",            # required: the thread id (the root post's)
      "posts": [                               # required, at least one: the root first
        {
          "id": "3987048990160038468", "code": "DdU1-6okapE",
          "link": "https://www.threads.com/@zuck/post/DdU1-6okapE",  # /t/<code> without author
          "type": "text",                      # text, image, video, carousel, repost, ...
          "text": "...", "language": "en",     # string or null
          "published_at": "2026-09-15T23:01:39Z",   # UTC ISO, or null
          "stats": {"like_count": 1585, "reply_count": 391, "repost_count": 129,
                    "quote_count": 30, "share_count": 109},          # each int or null
          "is_reply": false, "is_pinned_to_profile": false, "is_edited": false,
          "is_unavailable": false, "unavailable_reason": null,
          "media": {"type": "video", "image": "...", "video": "...",
                    "items": [{"type": "image", "image": "...", "video": null}]},  # or null
          "link_preview": {"link": "...", "title": "..."},  # or null
          "links": ["https://..."],
          "quoted_post": null, "reposted_post": {"id", "code", "link", "text", "published_at"},
          "topic": {"id": "18399895213044171", "name": "AI Threads"},  # the post's topic tag, or null
          "author": {"id": "63055343223", "username": "zuck"}   # threads_user only
        }, ...
      ],
      "found_by": {"query": "tag:saigon", "why": "trending"}   # discovery platforms only
    }

Privacy: for ``threads_user`` the author is the followed account, kept as id and username to
check against the source. Every other platform reads private people, so ``raw_item`` keeps no
author at all (links in the ``/t/<code>`` form, which names no one). Mentions, the people
replied to, full names and profile pictures are never kept.

Envelope mapping:
- ``external_id`` is the root post's id; ``url`` its link
  (``https://www.threads.com/@<handle>/post/<code>``, or ``/t/<code>``).
- ``text``: the posts' texts in order, whitespace collapsed. A repost has no text of its own:
  it reads as the reposted post's text. A quote's quoted text is not added.
- ``published_at``: the root's; the fetch time, estimated, when missing.
- ``author_label``: the source's label when the root is the followed account's own post (its
  username is the source's ``ref``); null for a repost, for anyone else and on other platforms.
- ``engagement``: reactions ← likes, comments ← direct replies, shares ← reposts + quotes +
  shares (the known ones); unknown counts left out. Threads shows logged-out readers no views.
- ``media_urls``: every kept post's images and videos.
- A thread with no text (an image-only post) is skipped as nothing to read, as is one whose root
  is unavailable (deleted, hidden), with the reason.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone

from observe.ingest import urls
from observe.ingest.envelope import SCHEMA_VERSION
from observe.ingest.normalize import collapse_whitespace, media_url_ok
from observe.ingest.platforms import ParseError, Skip
from observe.ingest.registry import Source

SITE = "https://www.threads.com"
# The platform whose items have a known author: the account the source follows.
AUTHORED_PLATFORM = "threads_user"

_POST_FIELDS = (
    "id", "code", "type", "text", "language", "published_at", "is_reply", "is_pinned_to_profile",
    "is_edited", "is_unavailable", "unavailable_reason",
)
_STATS = ("like_count", "reply_count", "repost_count", "quote_count", "share_count")


@dataclass(frozen=True)
class ThreadItem:
    id: str
    url: str
    username: str | None  # the root's author (threads_user only)
    type: str | None
    text: str | None  # joined, whitespace not yet collapsed
    published_at: datetime | None
    unavailable: str | None  # why the root can't be read, when it can't
    engagement: dict[str, int] = field(default_factory=dict)
    media_urls: tuple[str, ...] = ()
    links: tuple[str, ...] = ()


# ---- raw items (the scraper side) -----------------------------------------------------------

def raw_item(thread: dict, platform: str, found_by: dict | None = None) -> dict:
    """The raw item the scraper writes for one thread of the vendored parser
    (``{"id", "posts": [post…]}``): the root and its author's own continuations, each reduced
    to what the inbox needs. Only ``threads_user`` keeps an author (id and username). A
    discovered thread also carries ``found_by``: the query that found it (docs/specs/threads.md)."""
    posts = [p for p in thread.get("posts") or [] if isinstance(p, dict)]
    keep_author = platform == AUTHORED_PLATFORM
    if posts:
        root_author = _author_id(posts[0])
        # A continuation by anyone else (a reply shown inline) isn't part of the author's thread.
        posts = [posts[0], *(p for p in posts[1:] if root_author is not None and _author_id(p) == root_author)]
    item = {"id": thread.get("id"), "posts": [_raw_post(p, keep_author) for p in posts]}
    if found_by is not None:
        item["found_by"] = dict(found_by)
    return item


def _author_id(post: dict) -> str | None:
    author = post.get("author")
    return author.get("id") if isinstance(author, dict) else None


def _raw_post(post: dict, keep_author: bool) -> dict:
    out = {k: post.get(k) for k in _POST_FIELDS}
    out["link"] = post.get("link") if keep_author else _code_link(post.get("code"))
    stats = post.get("stats") if isinstance(post.get("stats"), dict) else {}
    out["stats"] = {k: stats.get(k) for k in _STATS}
    out["media"] = _raw_media(post.get("media"))
    preview = post.get("link_preview")
    out["link_preview"] = {"link": preview.get("link"), "title": preview.get("title")} if isinstance(preview, dict) else None
    out["links"] = [l.get("link") for l in post.get("links") or [] if isinstance(l, dict) and l.get("link")]
    topic = post.get("topic")
    # The post's topic tag: a subject, not a person (its link, emoji and flags dropped).
    out["topic"] = {"id": topic.get("id"), "name": topic.get("name")} if isinstance(topic, dict) else None
    for nested in ("quoted_post", "reposted_post"):
        inner = post.get(nested)
        out[nested] = (
            {"id": inner.get("id"), "code": inner.get("code"), "link": _code_link(inner.get("code")),
             "text": inner.get("text"), "published_at": inner.get("published_at")}
            if isinstance(inner, dict) else None
        )
    if keep_author:
        author = post.get("author")
        out["author"] = {"id": author.get("id"), "username": author.get("username")} if isinstance(author, dict) else None
    return out


def _raw_media(media: object) -> dict | None:
    if not isinstance(media, dict):
        return None
    items = [
        {"type": m.get("type"), "image": m.get("image"), "video": m.get("video")}
        for m in media.get("items") or [] if isinstance(m, dict)
    ]
    return {"type": media.get("type"), "image": media.get("image"), "video": media.get("video"), "items": items}


def _code_link(code: object) -> str | None:
    return f"{SITE}/t/{code}" if isinstance(code, str) and code else None


# ---- parse, adapt, offers (the ingest side) -------------------------------------------------

def parse(raw: object) -> list[ThreadItem]:
    if not isinstance(raw, dict):
        raise ParseError("threads raw item must be a JSON object (one thread)")
    thread_id = raw.get("id")
    if not isinstance(thread_id, str) or not thread_id.strip():
        raise ParseError("threads raw item has no thread id")
    posts = raw.get("posts")
    if not isinstance(posts, list) or not posts or not all(isinstance(p, dict) for p in posts):
        raise ParseError(f"thread {thread_id}: posts must be a non-empty list of objects")
    for post in posts:
        for name in ("id", "code", "link", "type", "text", "published_at", "unavailable_reason"):
            if post.get(name) is not None and not isinstance(post[name], str):
                raise ParseError(f"thread {thread_id}: post {name} must be a string or null, got {post[name]!r}")
    root = posts[0]
    if not root.get("id"):
        raise ParseError(f"thread {thread_id}: the root post has no id")

    reposted = root.get("reposted_post") if isinstance(root.get("reposted_post"), dict) else None
    if root.get("type") == "repost" and reposted is not None:
        text = reposted.get("text") if isinstance(reposted.get("text"), str) else None
    else:
        texts = [p["text"] for p in posts if p.get("text")]
        text = "\n\n".join(texts) if texts else None

    author = root.get("author") if isinstance(root.get("author"), dict) else {}
    username = author.get("username") if isinstance(author.get("username"), str) else None
    unavailable = None
    if root.get("is_unavailable") is True:
        unavailable = root.get("unavailable_reason") or "no reason given"
    return [
        ThreadItem(
            id=root["id"].strip(),
            url=_url(root, username),
            username=username,
            type=root.get("type"),
            text=text,
            published_at=_time(thread_id, root.get("published_at")),
            unavailable=unavailable,
            engagement=_engagement(root.get("stats")),
            media_urls=_media_urls(posts),
            links=_links(posts),
        )
    ]


def adapt(record: ThreadItem, source: Source, fetched_at: datetime) -> dict | Skip:
    if record.unavailable is not None:
        return Skip(f"threads post {record.id} is unavailable ({record.unavailable})", nothing_to_read=True)
    text = collapse_whitespace(record.text) if record.text else None
    if text is None:
        # Image- or video-only posts: nothing the pipeline can read.
        return Skip(f"threads post {record.id} has no text", nothing_to_read=True)
    return {
        "schema_version": SCHEMA_VERSION,
        "source_id": source.id,
        "item_kind": "post",
        "external_id": record.id,
        "parent_external_id": None,
        "url": record.url,
        "title": None,
        "text": text,
        "published_at": _utc_text(record.published_at or fetched_at),
        "published_at_estimated": record.published_at is None,
        "author_label": source.label if _own_post(record, source) else None,
        "engagement": dict(record.engagement),
        "media_urls": list(record.media_urls),
        "fetched_at": _utc_text(fetched_at),
    }


def offers(record: ThreadItem, source: Source) -> list[dict]:
    """Context offers (docs/specs/context-requests.md): the thread's replies when it has any
    (their count as the hint), and each link in it: a Threads or Facebook post to read, any
    other page an article."""
    found: list[dict] = []
    comments = record.engagement.get("comments", 0)
    if comments >= 1:
        post = {"platform": source.platform, "external_id": record.id, "url": record.url}
        found.append({"target": {"post": post}, "produces": "comments", "hint": {"comments": comments}})
    for link in record.links:
        url = urls.normalize(link)
        if url:
            produces = "post" if url.startswith((f"{SITE}/", "https://www.facebook.com/")) else "article"
            found.append({"target": {"url": url}, "produces": produces})
    return found


def _own_post(record: ThreadItem, source: Source) -> bool:
    if source.platform != AUTHORED_PLATFORM or record.type == "repost" or record.username is None:
        return False
    return record.username.lower() == source.ref.strip().lstrip("@").lower()


def _url(root: dict, username: str | None) -> str:
    code = root.get("code")
    if isinstance(code, str) and code:
        return f"{SITE}/@{username}/post/{code}" if username else f"{SITE}/t/{code}"
    return f"{SITE}/t/{root['id']}"  # never seen: the parser derives the code from the id


def _time(thread_id: str, value: object) -> datetime | None:
    if value is None:
        return None
    try:
        moment = datetime.fromisoformat(str(value).replace("Z", "+00:00"))
    except ValueError as exc:
        raise ParseError(f"thread {thread_id}: published_at {value!r} is not an ISO time") from exc
    if moment.tzinfo is None:
        raise ParseError(f"thread {thread_id}: published_at {value!r} has no time zone")
    return moment


def _count(value: object) -> int | None:
    return value if isinstance(value, int) and not isinstance(value, bool) and value >= 0 else None


def _engagement(stats: object) -> dict[str, int]:
    stats = stats if isinstance(stats, dict) else {}
    out = {}
    if (likes := _count(stats.get("like_count"))) is not None:
        out["reactions"] = likes
    if (replies := _count(stats.get("reply_count"))) is not None:
        out["comments"] = replies
    shares = [n for k in ("repost_count", "quote_count", "share_count") if (n := _count(stats.get(k))) is not None]
    if shares:
        out["shares"] = sum(shares)
    return out


def _media_urls(posts: list[dict]) -> tuple[str, ...]:
    found = []
    for post in posts:
        media = post.get("media")
        if not isinstance(media, dict):
            continue
        for entry in (media, *(m for m in media.get("items") or [] if isinstance(m, dict))):
            for key in ("image", "video"):
                value = entry.get(key)
                if isinstance(value, str) and media_url_ok(value):
                    found.append(value)
    return tuple(dict.fromkeys(found))


def _links(posts: list[dict]) -> tuple[str, ...]:
    found = []
    for post in posts:
        found.extend(l for l in post.get("links") or [] if isinstance(l, str) and l.strip())
        preview = post.get("link_preview")
        if isinstance(preview, dict) and isinstance(preview.get("link"), str) and preview["link"].strip():
            found.append(preview["link"])
    return tuple(dict.fromkeys(found))


def _utc_text(moment: datetime) -> str:
    return moment.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")
