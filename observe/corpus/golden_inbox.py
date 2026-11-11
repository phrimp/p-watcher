"""The golden items as inbox rows: what the pipeline would read for each labelled item.

The golden labels point at items of raw recordings (an RSS feed's ``<link>``, a Facebook
post id). The pipeline (``observe-pipeline llm eval``) reads inbox rows, so each recorded
item a golden file labels is turned into the row ingestion would have stored for it, with
ingestion's own platform adapters, and written to ``<root>/inbox/golden-items.jsonl``:
one JSON object per line, the ``ingest.raw_items`` columns (as in the other inbox
fixtures) plus ``golden_fixture`` (the golden file's ``fixture``) and ``golden_item``
(the item reference the golden file uses).

Only the items are exported, not the labels: a label checked or corrected by a person
is read from the golden file at evaluation time, so this file only changes with the
recordings. ``python -m observe.corpus.golden_inbox [root]`` rewrites it; a test checks
the committed one is current.
"""

from __future__ import annotations

import json
import sys
from datetime import datetime
from pathlib import Path

from observe.corpus import COMMITTED_ROOT, Corpus, CorpusError, load
from observe.ingest import registry
from observe.ingest.platforms import Skip, facebook_page, rss

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCES_YAML = REPO_ROOT / "config" / "sources.yaml"
OUTPUT = Path("inbox") / "golden-items.jsonl"


def rows(c: Corpus, sources: list[registry.Source]) -> list[dict]:
    """One inbox row per item labelled by any golden file of the corpus, in file order."""
    out: list[dict] = []
    for golden in sorted((f for f in c.fixtures.values() if f.kind == "golden"), key=lambda f: f.id):
        recording = c.fixtures.get(golden.labels or "")
        if recording is None:
            raise CorpusError(f"{golden.id}: labels {golden.labels!r}, which is not in the manifest")
        source = _source(recording.platform, recording.source.get("url", ""), sources, recording.id)
        captured = datetime.fromisoformat(recording.captured_at)
        items = _items(recording.platform, recording.path, source, captured, recording.id)
        for labelled in c.golden(golden.id):
            ref = json.dumps(labelled.item, sort_keys=True)
            if ref not in items:
                raise CorpusError(f"{golden.id}: item {labelled.item} has no inbox row (ingestion skips it)")
            out.append(items[ref] | {"golden_fixture": recording.id, "golden_item": labelled.item})
    return out


def _source(platform: str, url: str, sources: list[registry.Source], fixture_id: str) -> registry.Source:
    """The registry source the recording came from: same feed URL, or same page name."""
    page = url.rstrip("/").rsplit("/", 1)[-1].lower()
    for s in sources:
        if s.platform != platform:
            continue
        if (platform == "rss" and s.ref == url) or (platform == "facebook_page" and s.ref.lower() == page):
            return s
    raise CorpusError(f"{fixture_id}: no source in sources.yaml for {platform} {url!r}")


def _items(platform: str, path: Path, source: registry.Source, captured: datetime, fixture_id: str) -> dict:
    """The recording's inbox rows, keyed by the golden item reference (as sorted JSON)."""
    out: dict[str, dict] = {}
    if platform == "rss":
        for raw in rss.split_feed(path.read_bytes()):
            for record in rss.parse(raw):
                row = rss.adapt(record, source, captured)
                if not isinstance(row, Skip):
                    out[json.dumps({"link": (record.link or "").strip()}, sort_keys=True)] = row
        return out
    if platform == "facebook_page":
        # The corpus holds parsed posts (id, created_at, url, text), not the scraper's raw
        # items: the same fields go through the page adapter.
        doc = json.loads(path.read_text(encoding="utf-8"))
        for post in doc["posts"]:
            created = post.get("created_at")
            record = facebook_page.PagePost(
                id=post["id"],
                creation_time=int(datetime.fromisoformat(created).timestamp()) if created else None,
                url=post.get("url"),
                title=None,
                text=post.get("text"),
            )
            row = facebook_page.adapt(record, source, captured)
            if not isinstance(row, Skip):
                out[json.dumps({"post_id": post["id"]}, sort_keys=True)] = row
        return out
    raise CorpusError(f"{fixture_id}: golden items are not supported for platform {platform!r}")


def write(root: Path, privacy: str) -> Path:
    exported = rows(load(root, privacy), registry.load_sources(SOURCES_YAML))
    target = root / OUTPUT
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in exported), encoding="utf-8")
    return target


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    root = Path(args[0]) if args else COMMITTED_ROOT
    privacy = "public" if root.resolve() == COMMITTED_ROOT.resolve() else "private"
    try:
        target = write(root, privacy)
    except (CorpusError, OSError, ValueError, KeyError) as e:
        print(f"golden_inbox: {e}", file=sys.stderr)
        return 1
    print(f"wrote {target}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
