"""Source registry: loads and validates sources.yaml (docs/specs/ingestion.md).

Re-read on every job and every cron sync; there is no long-lived process. Invalid
content raises RegistryError naming the source id (or position) and the field.
"""

from __future__ import annotations

import os
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import yaml

PLATFORMS = ("rss", "facebook_page", "facebook_group", "web", "threads_user", "threads_search", "threads_trending")
TRUST_LEVELS = ("official", "outlet", "community", "unknown")
SCOPES = ("city", "national")
# A source without a scope covers anywhere; the pipeline reads the same default.
DEFAULT_SCOPE = "national"

# Ids end up in cron lines and lock-file names, so keep them shell- and path-safe.
_ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")

_REQUIRED = ("id", "platform", "ref", "interval_minutes", "enabled", "trust")
_OPTIONAL = ("hot_interval_minutes", "label", "scope", "options")

# Platforms whose reference may be a list (docs/specs/threads.md), with the most queries one
# source may hold.
MAX_QUERIES = {"threads_search": 20}
_MAX_TAG_CHARS = 100  # the vendored parser's limit (refs.resolve_tag)
_QUERY_RE = re.compile(r"^(recent|top|tag):(.*)$", re.S | re.I)
_COUNTRY_RE = re.compile(r"^[A-Z]{2}$")
# Platform-specific options and their defaults; any other platform takes none.
_TRENDING_DEFAULTS = {"always_tags": (), "trending_tags": 3}
OPTION_DEFAULTS: dict[str, dict[str, Any]] = {"threads_trending": _TRENDING_DEFAULTS}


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
    # One reference, or for a LIST_REF_PLATFORMS platform the tuple of its queries.
    ref: str | tuple[str, ...]
    interval_minutes: int
    hot_interval_minutes: int | None
    enabled: bool
    trust: str
    # Display name of the page or outlet; becomes the envelope's author_label.
    label: str | None = None
    # What the source covers: "city" (only Ho Chi Minh City) or "national" (anywhere; the
    # pipeline's quality gate then wants a hint of the city in each item). Default national.
    scope: str = DEFAULT_SCOPE
    # Platform-specific options, validated, as (name, value) pairs (lists as tuples).
    options: tuple[tuple[str, Any], ...] = ()

    @property
    def refs(self) -> tuple[str, ...]:
        """The references one run reads: the list, or the one reference."""
        return self.ref if isinstance(self.ref, tuple) else (self.ref,)

    def option(self, name: str) -> Any:
        """An option's value, or the platform's default. KeyError for an option the platform
        doesn't take."""
        return dict(self.options).get(name, OPTION_DEFAULTS[self.platform][name])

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

    ref = _ref(platform, entry["ref"], fail)
    options = _options(platform, entry.get("options"), fail)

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
        options=options,
    )


def _ref(platform: str, ref: object, fail) -> str | tuple[str, ...]:
    if platform in MAX_QUERIES:
        return _queries(ref, MAX_QUERIES[platform], fail)
    if isinstance(ref, list):
        raise fail("ref", f"{platform} sources read one reference, not a list")
    if not isinstance(ref, str) or not ref.strip():
        raise fail("ref", "must be a non-empty string")
    if platform == "threads_trending" and not _COUNTRY_RE.match(ref):
        raise fail("ref", f"{ref!r} is not a two-letter country code in capitals (VN)")
    return ref


def _queries(ref: object, limit: int, fail) -> tuple[str, ...]:
    """Search queries: ``recent:<words>``, ``top:<words>`` or ``tag:<name>``."""
    entries = ref if isinstance(ref, list) else [ref]
    if not entries:
        raise fail("ref", "needs at least one query")
    if len(entries) > limit:
        raise fail("ref", f"{len(entries)} queries: at most {limit}")
    queries: list[str] = []
    seen: set[str] = set()
    for entry in entries:
        match = _QUERY_RE.match(entry) if isinstance(entry, str) else None
        if match is None:
            raise fail("ref", f"{entry!r} must start with recent:, top: or tag:")
        kind, words = match.group(1).lower(), " ".join(match.group(2).split())
        if kind == "tag":
            words = words.lstrip("#").strip()
        if not words:
            raise fail("ref", f"{entry!r} has no words")
        if kind == "tag" and len(words) > _MAX_TAG_CHARS:
            raise fail("ref", f"{entry!r}: a tag has at most {_MAX_TAG_CHARS} characters")
        query = f"{kind}:{words}"
        if query.casefold() in seen:
            raise fail("ref", f"{entry!r} is listed twice")
        seen.add(query.casefold())
        queries.append(query)
    return tuple(queries)


def check_queries(queries: object) -> tuple[str, ...]:
    """A search source's queries checked as the registry checks them (for the scraper, which
    gets them on its command line). Raises RegistryError."""
    return _queries(queries, MAX_QUERIES["threads_search"], _bare_fail)


def trending_options(options: object) -> dict[str, Any]:
    """A trending source's options checked as the registry checks them, with the defaults
    filled in (for the scraper, which gets them as JSON). Raises RegistryError."""
    return {**_TRENDING_DEFAULTS, **dict(_options("threads_trending", options, _bare_fail))}


def _bare_fail(field: str, problem: str) -> RegistryError:
    return RegistryError(f"{field}: {problem}")


def _options(platform: str, options: object, fail) -> tuple[tuple[str, Any], ...]:
    if options is None:
        return ()
    if platform not in OPTION_DEFAULTS:
        raise fail("options", f"{platform} sources take no options")
    if not isinstance(options, dict):
        raise fail("options", "must be a mapping of option names to values")
    unknown = set(options) - set(OPTION_DEFAULTS[platform])
    if unknown:
        raise fail("options", f"unknown option {sorted(unknown)[0]!r} (have: {', '.join(OPTION_DEFAULTS[platform])})")
    parsed: dict[str, Any] = {}
    if "trending_tags" in options:
        count = options["trending_tags"]
        if isinstance(count, bool) or not isinstance(count, int) or not 0 <= count <= 10:
            raise fail("options", f"trending_tags must be a whole number from 0 to 10, got {count!r}")
        parsed["trending_tags"] = count
    if "always_tags" in options:
        tags = options["always_tags"]
        if not isinstance(tags, list):
            raise fail("options", "always_tags must be a list of tag names")
        if len(tags) > 10:
            raise fail("options", f"always_tags has {len(tags)} tags: at most 10")
        names: list[str] = []
        for tag in tags:
            name = " ".join(str(tag).split()).lstrip("#").strip() if isinstance(tag, str) else ""
            if not name:
                raise fail("options", f"always_tags: {tag!r} has no words")
            if len(name) > _MAX_TAG_CHARS:
                raise fail("options", f"always_tags: {tag!r} has more than {_MAX_TAG_CHARS} characters")
            if name.casefold() in {n.casefold() for n in names}:
                raise fail("options", f"always_tags: {tag!r} is listed twice")
            names.append(name)
        parsed["always_tags"] = tuple(names)
    return tuple(sorted(parsed.items()))


def _minutes(value: object) -> int | None:
    # bool is an int subclass; `interval_minutes: true` is a typo, not 1 minute.
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        return None
    return value
