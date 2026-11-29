"""Real-data corpus: recorded source outputs, Places answers and golden labels.

Two roots, each with a ``manifest.yaml``:
- ``corpus/`` (committed): public sources only (official pages, news outlets).
- ``corpus-local/`` (git-ignored): private-class sources (community pages, groups, comments).

Manifest format::

    version: 1
    fixtures:
      - id: rss-vnexpress-20261106          # unique within the root
        kind: recording | golden | cases      # cases: labelled test tables for a pipeline module
        path: rss/vnexpress-thoi-su-20261106.xml   # relative to the root
        platform: rss | facebook_page | places | ...
        source: {name: ..., url: ...}
        captured_at: "2026-11-06T03:56:46Z"  # ISO 8601 with zone
        privacy: public | private
        quirks: [...]                         # known quirks this fixture covers
        notes: ...
        labels: <fixture id>                  # golden only: the fixture it labels

Every file under a root except the manifest must be listed, and every entry's file must exist.
"""

from __future__ import annotations

import os
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path

import yaml

from observe.corpus.golden import (  # noqa: F401  (re-exported)
    LEGACY_CATEGORIES,
    ROLES,
    STATUSES,
    GoldenError,
    GoldenItem,
    Label,
    Mention,
    item_refs,
    parse_items,
)

REPO_ROOT = Path(__file__).resolve().parents[2]
COMMITTED_ROOT = REPO_ROOT / "corpus"
LOCAL_ROOT = REPO_ROOT / "corpus-local"
MANIFEST = "manifest.yaml"


class CorpusError(Exception):
    pass


@dataclass(frozen=True)
class Fixture:
    id: str
    kind: str
    path: Path  # absolute
    platform: str
    source: dict
    captured_at: str
    privacy: str
    quirks: list = field(default_factory=list)
    notes: str = ""
    labels: str | None = None


@dataclass
class Corpus:
    root: Path
    fixtures: dict[str, Fixture]

    def unlisted_files(self) -> list[Path]:
        """Files under the root (other than the manifest) with no manifest entry."""
        listed = {f.path for f in self.fixtures.values()}
        return sorted(
            p for p in self.root.rglob("*") if p.is_file() and p.name != MANIFEST and p not in listed
        )

    def fixture(self, fixture_id: str) -> Fixture:
        try:
            return self.fixtures[fixture_id]
        except KeyError:
            raise CorpusError(f"{self.root / MANIFEST}: no fixture {fixture_id!r}") from None

    def golden(self, golden_id: str) -> list[GoldenItem]:
        """The validated items of a golden fixture; each must point at an item of its recording."""
        g = self.fixture(golden_id)
        if g.kind != "golden":
            raise CorpusError(f"{golden_id}: not a golden fixture (kind {g.kind!r})")
        rec = self.fixtures.get(g.labels or "")
        if rec is None or rec.kind != "recording":
            raise CorpusError(f"{golden_id}: labels {g.labels!r} is not a recording in this corpus")
        try:
            doc = yaml.safe_load(g.path.read_text(encoding="utf-8"))
            return parse_items(doc, rec.id, item_refs(rec.platform, rec.path))
        except (OSError, yaml.YAMLError, GoldenError) as e:
            raise CorpusError(f"{golden_id} ({g.path}): {e}") from e

    def missing_files(self) -> list[str]:
        """Ids of manifest entries whose file does not exist."""
        return sorted(f.id for f in self.fixtures.values() if not f.path.is_file())


def load(root: Path, privacy: str) -> Corpus:
    """Load and validate a root's manifest; every entry must have the given privacy class."""
    manifest_path = root / MANIFEST
    try:
        doc = yaml.safe_load(manifest_path.read_text(encoding="utf-8"))
    except (OSError, yaml.YAMLError) as e:
        raise CorpusError(f"{manifest_path}: cannot read manifest: {e}") from e
    if not isinstance(doc, dict) or not isinstance(doc.get("fixtures"), list):
        raise CorpusError(f"{manifest_path}: expected a mapping with a 'fixtures' list")
    fixtures: dict[str, Fixture] = {}
    for n, entry in enumerate(doc["fixtures"]):
        try:
            f = _fixture(root, entry, n)
        except CorpusError as e:
            raise CorpusError(f"{manifest_path}: {e}") from e
        if f.privacy != privacy:
            raise CorpusError(
                f"{manifest_path}: {f.id}: privacy is {f.privacy!r}, "
                f"but this corpus holds only {privacy!r} fixtures"
            )
        if f.id in fixtures:
            raise CorpusError(f"{manifest_path}: {f.id}: duplicate fixture id")
        fixtures[f.id] = f
    return Corpus(root=root, fixtures=fixtures)


KINDS = ("recording", "golden", "cases")
PRIVACY = ("public", "private")


def _fixture(root: Path, entry: object, n: int) -> Fixture:
    if not isinstance(entry, dict):
        raise CorpusError(f"entry {n}: expected a mapping")
    fid = entry.get("id")
    if not isinstance(fid, str) or not fid:
        raise CorpusError(f"entry {n}: id must be a non-empty string")

    def text(name: str, required: bool = True) -> str:
        value = entry.get(name)
        if value is None and not required:
            return ""
        if not isinstance(value, str) or not value.strip():
            raise CorpusError(f"{fid}: {name} must be a non-empty string")
        return value

    kind = text("kind")
    if kind not in KINDS:
        raise CorpusError(f"{fid}: kind must be one of {', '.join(KINDS)}, got {kind!r}")
    privacy = text("privacy")
    if privacy not in PRIVACY:
        raise CorpusError(f"{fid}: privacy must be one of {', '.join(PRIVACY)}, got {privacy!r}")
    rel = Path(text("path"))
    if rel.is_absolute() or ".." in rel.parts or rel.name == MANIFEST:
        raise CorpusError(f"{fid}: path must be relative, inside the corpus, and not the manifest")
    captured_at = text("captured_at")
    try:
        when = datetime.fromisoformat(captured_at)
    except ValueError as e:
        raise CorpusError(f"{fid}: captured_at {captured_at!r} is not ISO 8601: {e}") from e
    if when.tzinfo is None:
        raise CorpusError(f"{fid}: captured_at {captured_at!r} has no timezone")
    source = entry.get("source")
    if not isinstance(source, dict) or not isinstance(source.get("name"), str) or not source["name"]:
        raise CorpusError(f"{fid}: source must be a mapping with a name (and url)")
    quirks = entry.get("quirks", [])
    if not isinstance(quirks, list) or not all(isinstance(q, str) for q in quirks):
        raise CorpusError(f"{fid}: quirks must be a list of strings")
    labels = entry.get("labels")
    if kind == "golden" and (not isinstance(labels, str) or not labels):
        raise CorpusError(f"{fid}: a golden fixture needs labels: <fixture id>")
    if kind != "golden" and labels is not None:
        raise CorpusError(f"{fid}: labels is only allowed on golden fixtures")
    return Fixture(
        id=fid,
        kind=kind,
        path=root / rel,
        platform=text("platform"),
        source=source,
        captured_at=captured_at,
        privacy=privacy,
        quirks=quirks,
        notes=text("notes", required=False),
        labels=labels,
    )


def committed() -> Corpus:
    return load(COMMITTED_ROOT, privacy="public")


def require_local(root: Path | None = None) -> Corpus:
    """The local private corpus; skips the calling test when it is absent (e.g. a fresh clone).

    Default location: ``OBSERVE_CORPUS_LOCAL`` (where the test stack mounts it), else
    ``corpus-local/`` in the repo.
    """
    if root is None:
        root = Path(os.environ.get("OBSERVE_CORPUS_LOCAL") or LOCAL_ROOT)
    if not (root / MANIFEST).is_file():
        import pytest

        pytest.skip(
            f"local private corpus not present ({root / MANIFEST} missing): "
            "corpus-local/ is git-ignored; copy it from a machine that has it to run this test"
        )
    return load(root, privacy="private")
