"""Golden items: labels in the shape of the pipeline's `understand` output (docs/specs/pipeline.md).

Golden file format::

    fixture: rss-tuoitre-20261106      # the recording these items label (same corpus)
    labelled_at: "2026-11-06"
    items:
      - item: {link: ...}              # rss: the item's <link>; facebook_page: {post_id: ...}
        title: ...                     # for human readers only
        labelled_by: claude            # or a person's name
        human_checked: false
        in_hcmc: true
        label:
          category: news/incident      # an id of config/categories.yaml
          summary: ...
          mentions: [{place: ..., role: site, district: ...}]   # ROLES; district may be ""
          status: resolved             # STATUSES
          needs_location: false

An old bare category id (`incident`, from before the groups) is read as its news category
(`news/incident`), as the pipeline reads it.

What each field means (category boundaries, which places to list): docs/understand-guide.md,
the definitions the labels, reviewers and the LLM prompt all follow.

`status` is not enumerated by the pipeline spec yet; STATUSES is the set the seed uses:
planned (announced, not started), ongoing, resolved (over), info (not an event).
`needs_location`: an in-city event that belongs on the map but names no site or segment.
"""

from __future__ import annotations

import functools
import json
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path

import yaml

CATEGORIES_YAML = Path(__file__).resolve().parents[2] / "config" / "categories.yaml"
# The category ids of before the groups, all news (docs/specs/categories.md, "Migration").
LEGACY_CATEGORIES = ("incident", "traffic", "utilities", "notice", "weather", "infrastructure", "community", "other")
ROLES = ("site", "segment_start", "segment_end", "area", "reference", "person")
STATUSES = ("planned", "ongoing", "resolved", "info")


class GoldenError(Exception):
    pass


@functools.cache
def categories() -> tuple[str, ...]:
    """The category ids of config/categories.yaml (the pipeline's list)."""
    try:
        doc = yaml.safe_load(CATEGORIES_YAML.read_text(encoding="utf-8"))
        return tuple(c["id"] for c in doc["categories"])
    except (OSError, yaml.YAMLError, KeyError, TypeError) as e:
        raise GoldenError(f"cannot read the category list {CATEGORIES_YAML}: {e}") from e


def _category(label: dict) -> str:
    value = label.get("category")
    if value in LEGACY_CATEGORIES:
        value = f"news/{value}"
    if value not in categories():
        raise GoldenError(f"category must be one of {', '.join(categories())}, not {value!r}")
    return value


@dataclass(frozen=True)
class Mention:
    place: str
    role: str
    district: str = ""


@dataclass(frozen=True)
class Label:
    category: str
    summary: str
    mentions: list[Mention]
    status: str
    needs_location: bool


@dataclass(frozen=True)
class GoldenItem:
    item: dict
    title: str
    labelled_by: str
    human_checked: bool
    in_hcmc: bool
    label: Label


def item_refs(platform: str, path: Path) -> list[dict]:
    """The item references a golden file may use for a recording of this platform."""
    try:
        if platform == "rss":
            root = ET.fromstring(path.read_bytes())
            return [{"link": (it.findtext("link") or "").strip()} for it in root.iter("item")]
        if platform == "facebook_page":
            doc = json.loads(path.read_text(encoding="utf-8"))
            return [{"post_id": p["id"]} for p in doc["posts"]]
    except (OSError, ET.ParseError, ValueError, KeyError, TypeError) as e:
        raise GoldenError(f"cannot read items of {path}: {e}") from e
    raise GoldenError(f"golden labels are not supported for platform {platform!r}")


def parse_items(doc: object, fixture_id: str, valid_refs: list[dict]) -> list[GoldenItem]:
    if not isinstance(doc, dict) or not isinstance(doc.get("items"), list):
        raise GoldenError("expected a mapping with an 'items' list")
    if doc.get("fixture") != fixture_id:
        raise GoldenError(f"fixture is {doc.get('fixture')!r}, but the manifest says it labels {fixture_id!r}")
    seen: list[dict] = []
    out = []
    for n, raw in enumerate(doc["items"]):
        try:
            item = _item(raw, valid_refs)
        except GoldenError as e:
            raise GoldenError(f"item {n}: {e}") from e
        if item.item in seen:
            raise GoldenError(f"item {n}: item {item.item} is labelled twice")
        seen.append(item.item)
        out.append(item)
    return out


def _item(raw: object, valid_refs: list[dict]) -> GoldenItem:
    if not isinstance(raw, dict):
        raise GoldenError("expected a mapping")
    ref = raw.get("item")
    if ref not in valid_refs:
        raise GoldenError(f"item {ref!r} is not an item of the labelled recording")
    label = raw.get("label")
    if not isinstance(label, dict):
        raise GoldenError("label must be a mapping")
    mentions = label.get("mentions")
    if not isinstance(mentions, list):
        raise GoldenError("label.mentions must be a list")
    return GoldenItem(
        item=ref,
        title=_str(raw, "title", allow_empty=True),
        labelled_by=_str(raw, "labelled_by"),
        human_checked=_bool(raw, "human_checked"),
        in_hcmc=_bool(raw, "in_hcmc"),
        label=Label(
            category=_category(label),
            summary=_str(label, "summary"),
            mentions=[_mention(m, i) for i, m in enumerate(mentions)],
            status=_choice(label, "status", STATUSES),
            needs_location=_bool(label, "needs_location"),
        ),
    )


def _mention(raw: object, n: int) -> Mention:
    if not isinstance(raw, dict):
        raise GoldenError(f"mention {n}: expected a mapping")
    try:
        return Mention(
            place=_str(raw, "place"),
            role=_choice(raw, "role", ROLES),
            district=_str(raw, "district", allow_empty=True),
        )
    except GoldenError as e:
        raise GoldenError(f"mention {n}: {e}") from e


def _str(obj: dict, name: str, allow_empty: bool = False) -> str:
    value = obj.get(name)
    if not isinstance(value, str) or (not allow_empty and not value.strip()):
        raise GoldenError(f"{name} must be a {'' if allow_empty else 'non-empty '}string, got {value!r}")
    return value


def _bool(obj: dict, name: str) -> bool:
    value = obj.get(name)
    if not isinstance(value, bool):
        raise GoldenError(f"{name} must be true or false, got {value!r}")
    return value


def _choice(obj: dict, name: str, allowed: tuple[str, ...]) -> str:
    value = obj.get(name)
    if value not in allowed:
        raise GoldenError(f"{name} must be one of {', '.join(allowed)}, got {value!r}")
    return value
