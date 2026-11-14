"""Source registry: loads and validates sources.yaml (docs/specs/ingestion.md).

Re-read on every job and every cron sync; there is no long-lived process. Invalid
content raises RegistryError naming the source id (or position) and the field.
"""

from __future__ import annotations

import os
import re
from dataclasses import dataclass
from pathlib import Path

import yaml

PLATFORMS = ("rss", "facebook_page", "facebook_group", "web", "threads_user")
TRUST_LEVELS = ("official", "outlet", "community", "unknown")
SCOPES = ("city", "national")
# A source without a scope covers anywhere; the pipeline reads the same default.
DEFAULT_SCOPE = "national"

# Ids end up in cron lines and lock-file names, so keep them shell- and path-safe.
_ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")

_REQUIRED = ("id", "platform", "ref", "interval_minutes", "enabled", "trust")
_OPTIONAL = ("hot_interval_minutes", "label", "scope")


# The file operators edit, mounted from the host's config folder.
LIVE_SOURCES = Path("config/sources.yaml")
# Names the file commands read by default instead. The ops container sets it to cron sync's
# accepted copy, so a bad edit to the live file can't break status, replay or manual jobs.
SOURCES_FILE_ENV = "OBSERVE_SOURCES_FILE"


def accepted_copy() -> Path | None:
    """The file ``$OBSERVE_SOURCES_FILE`` names, if set."""
    configured = os.environ.get(SOURCES_FILE_ENV, "").strip()
    return Path(configured) if configured else None


def default_sources_path(live: Path = LIVE_SOURCES) -> Path:
    """The sources file a command reads when not given ``--sources``: the accepted copy,
    or the live file while there is none yet (the scheduler has never run cron sync)."""
    accepted = accepted_copy()
    return accepted if accepted is not None and accepted.exists() else live


class RegistryError(ValueError):
    """sources.yaml is unreadable or a source entry is invalid."""


@dataclass(frozen=True)
class Source:
    id: str
    platform: str
    ref: str
    interval_minutes: int
    hot_interval_minutes: int | None
    enabled: bool
    trust: str
    # Display name of the page or outlet; becomes the envelope's author_label.
    label: str | None = None
    # What the source covers: "city" (only Ho Chi Minh City) or "national" (anywhere; the
    # pipeline's quality gate then wants a hint of the city in each item). Default national.
    scope: str = DEFAULT_SCOPE

    @property
    def tick_minutes(self) -> int:
        """Cron tick: the hot interval, or the interval when there is none."""
        if self.hot_interval_minutes is not None:
            return self.hot_interval_minutes
        return self.interval_minutes


def parse_sources(text: str) -> list[Source]:
    """Parse and validate sources.yaml content. Raises RegistryError."""
    try:
        doc = yaml.safe_load(text)
    except yaml.YAMLError as exc:
        raise RegistryError(f"sources.yaml is not valid YAML: {exc}") from exc

    if not isinstance(doc, dict) or "sources" not in doc:
        raise RegistryError("sources.yaml: top level must be a mapping with a 'sources' list")
    unknown_top = set(doc) - {"sources", "context"}
    if unknown_top:
        raise RegistryError(f"sources.yaml: unknown top-level field(s): {', '.join(sorted(unknown_top))}")
    entries = doc["sources"]
    if not isinstance(entries, list):
        raise RegistryError("sources.yaml: 'sources' must be a list")

    sources: list[Source] = []
    seen: set[str] = set()
    for position, entry in enumerate(entries, start=1):
        source = _parse_entry(entry, position)
        if source.id in seen:
            raise RegistryError(f"source {source.id!r}: field 'id': duplicate id")
        seen.add(source.id)
        sources.append(source)
    return sources


@dataclass(frozen=True)
class ContextJob:
    """A resolver's entry in the ``context`` section: whether its context job runs, how
    often, how many requests per run, and its time limit (docs/specs/context-requests.md)."""

    resolver: str
    enabled: bool
    interval_minutes: int
    batch: int
    timeout_seconds: int

    @property
    def subject(self) -> str:
        """Its name in fetch runs, source state, locks and alerts."""
        return f"context.{self.resolver}"


_CONTEXT_FIELDS = ("resolver", "enabled", "interval_minutes", "batch", "timeout_seconds")


def parse_context(text: str, declared: set[str] | None = None) -> list[ContextJob]:
    """The ``context`` section of sources.yaml (none: no context jobs). Each resolver must
    be declared (``observe.ingest.resolvers.RESOLVERS``, or ``declared``). Raises
    RegistryError."""
    if declared is None:
        from observe.ingest.resolvers import RESOLVERS

        declared = set(RESOLVERS)
    try:
        doc = yaml.safe_load(text)
    except yaml.YAMLError as exc:
        raise RegistryError(f"sources.yaml is not valid YAML: {exc}") from exc
    entries = doc.get("context", []) if isinstance(doc, dict) else []
    if entries is None:
        entries = []
    if not isinstance(entries, list):
        raise RegistryError("sources.yaml: 'context' must be a list")
    jobs: list[ContextJob] = []
    for position, entry in enumerate(entries, start=1):
        if not isinstance(entry, dict):
            raise RegistryError(f"context #{position}: must be a mapping")
        name = entry.get("resolver")
        label = f"context {name!r}" if isinstance(name, str) else f"context #{position}"
        missing = [f for f in _CONTEXT_FIELDS if f not in entry]
        if missing:
            raise RegistryError(f"{label}: field '{missing[0]}': missing")
        unknown = set(entry) - set(_CONTEXT_FIELDS)
        if unknown:
            raise RegistryError(f"{label}: field '{sorted(unknown)[0]}': unknown field")
        if name not in declared:
            raise RegistryError(f"{label}: field 'resolver': no such resolver (have: {', '.join(sorted(declared)) or 'none'})")
        if any(job.resolver == name for job in jobs):
            raise RegistryError(f"{label}: field 'resolver': listed twice")
        if not isinstance(entry["enabled"], bool):
            raise RegistryError(f"{label}: field 'enabled': must be true or false")
        numbers = {f: _minutes(entry[f]) for f in ("interval_minutes", "batch", "timeout_seconds")}
        for field_name, value in numbers.items():
            if value is None:
                raise RegistryError(f"{label}: field '{field_name}': must be a positive integer")
        jobs.append(ContextJob(name, entry["enabled"], numbers["interval_minutes"], numbers["batch"],
                               numbers["timeout_seconds"]))
    return jobs


def get_context_job(jobs: list[ContextJob], resolver: str) -> ContextJob:
    for job in jobs:
        if job.resolver == resolver:
            return job
    raise RegistryError(f"resolver {resolver!r}: not in the context section of sources.yaml")


def load_sources(path: Path) -> list[Source]:
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise RegistryError(f"cannot read {path}: {exc}") from exc
    return parse_sources(text)


def get_source(sources: list[Source], source_id: str) -> Source:
    for source in sources:
        if source.id == source_id:
            return source
    raise RegistryError(f"source {source_id!r}: not in sources.yaml")


def _parse_entry(entry: object, position: int) -> Source:
    if not isinstance(entry, dict):
        raise RegistryError(f"source #{position}: must be a mapping")

    raw_id = entry.get("id")
    label = f"source {raw_id!r}" if isinstance(raw_id, str) and raw_id else f"source #{position}"

    def fail(field: str, problem: str) -> RegistryError:
        return RegistryError(f"{label}: field '{field}': {problem}")

    for field in _REQUIRED:
        if field not in entry:
            raise fail(field, "missing")
    unknown = set(entry) - set(_REQUIRED) - set(_OPTIONAL)
    if unknown:
        raise fail(sorted(unknown)[0], "unknown field")

    source_id = entry["id"]
    if not isinstance(source_id, str) or not _ID_RE.match(source_id):
        raise fail("id", "must be letters, digits, '.', '_' or '-' (starting with a letter or digit)")

    platform = entry["platform"]
    if platform not in PLATFORMS:
        raise fail("platform", f"{platform!r} is not one of {', '.join(PLATFORMS)}")

    ref = entry["ref"]
    if not isinstance(ref, str) or not ref.strip():
        raise fail("ref", "must be a non-empty string")

    interval = _minutes(entry["interval_minutes"])
    if interval is None:
        raise fail("interval_minutes", "must be a positive integer")

    hot = entry.get("hot_interval_minutes")
    if hot is not None:
        hot = _minutes(hot)
        if hot is None:
            raise fail("hot_interval_minutes", "must be a positive integer")
        if hot > interval:
            raise fail("hot_interval_minutes", f"{hot} is longer than interval_minutes {interval}")

    enabled = entry["enabled"]
    if not isinstance(enabled, bool):
        raise fail("enabled", "must be true or false")

    trust = entry["trust"]
    if trust not in TRUST_LEVELS:
        raise fail("trust", f"{trust!r} is not one of {', '.join(TRUST_LEVELS)}")

    display_label = entry.get("label")
    if display_label is not None and (not isinstance(display_label, str) or not display_label.strip()):
        raise fail("label", "must be a non-empty string when present")

    scope = entry.get("scope", DEFAULT_SCOPE)
    if scope not in SCOPES:
        raise fail("scope", f"{scope!r} is not one of {', '.join(SCOPES)}")

    return Source(
        id=source_id,
        platform=platform,
        ref=ref,
        interval_minutes=interval,
        hot_interval_minutes=hot,
        enabled=enabled,
        trust=trust,
        label=display_label,
        scope=scope,
    )


def _minutes(value: object) -> int | None:
    # bool is an int subclass; `interval_minutes: true` is a typo, not 1 minute.
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        return None
    return value
