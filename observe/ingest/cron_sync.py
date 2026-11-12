"""Cron sync: sources.yaml -> the tool-managed block of the crontab.

The core (`sync_crontab`) is pure: crontab text in, crontab text out. Lines outside
the managed block are never touched. The block's BEGIN marker stores the sha256 of
the sources.yaml text and the commands it was generated from; when that hash
matches, nothing changes (this is how the every-minute reload stays cheap). Besides
one line per enabled source, the block runs cron sync every minute and, when
configured, payload retention once a day (``RETENTION_SCHEDULE``), and one line per
enabled context job (the ``context`` section: docs/specs/context-requests.md). Invalid YAML
raises CronSyncError and the caller keeps the old crontab.

Every run, the CLI also publishes the resolver catalog (``ingest.context_resolvers``):
every declared resolver with whether its context job is on, in one transaction. It runs
after the crontab is written, so a database outage never holds back a schedule change, and
a catalog lost or emptied is written again within a minute.

The CLI (`observe-cron-sync --crontab PATH`) works on the crontab file supercronic runs,
on the `cron-state` volume. Only when the block changed does it replace that file by
rename; supercronic runs with `-inotify` and reloads when the old file goes (see
docs/specs/containers.md). Next to the crontab it keeps `sources.active.yaml`, the last
sources.yaml it accepted, which is the file the job lines read, and a `heartbeat` touched
on every run for the container's health check. With no valid sources.yaml and no crontab
yet, it installs a crontab holding only the sync line, so fixing the file recovers the
schedule. `--dry-run` prints instead of writing.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import shlex
import sys
import tempfile
from dataclasses import dataclass, replace
from pathlib import Path

from observe.ingest.registry import ContextJob, RegistryError, Source, parse_context, parse_sources
from observe.ingest.resolvers import RESOLVERS, Resolver

BEGIN_MARKER = "# BEGIN observe-managed block (written by observe-cron-sync, do not edit)"
END_MARKER = "# END observe-managed block"
# Payload retention: once a day, off the hour when most source lines fire.
RETENTION_SCHEDULE = "17 3 * * *"
ACTIVE_SOURCES_NAME = "sources.active.yaml"
HEARTBEAT_NAME = "heartbeat"
_BEGIN_RE = re.compile(re.escape(BEGIN_MARKER) + r" sources-sha256=([0-9a-f]{64})$")


class CronSyncError(Exception):
    """The block can't be generated or placed; the existing crontab must be kept."""


@dataclass(frozen=True)
class CronSettings:
    job_command: str  # cron line runs: <job_command> <source_id>
    sync_command: str  # the every-minute cron sync line
    retention_command: str | None = None  # the daily payload retention line, if any
    # cron line runs: <context_command> <resolver>; None: no context jobs
    context_command: str | None = None


@dataclass(frozen=True)
class SyncResult:
    crontab: str
    changed: bool
    # The resolver catalog to publish (every declared resolver); empty when unchanged.
    catalog: tuple[dict, ...] = ()


def sync_crontab(
    sources_yaml: str, crontab: str, settings: CronSettings, resolvers: dict[str, Resolver] | None = None
) -> SyncResult:
    declared = RESOLVERS if resolvers is None else resolvers
    yaml_hash = _block_hash(sources_yaml, settings, declared)
    lines = crontab.splitlines()
    span = _find_block(lines)

    if span is not None:
        match = _BEGIN_RE.match(lines[span[0]])
        if match and match.group(1) == yaml_hash:
            return SyncResult(crontab=crontab, changed=False)

    try:
        sources = parse_sources(sources_yaml)
        jobs = parse_context(sources_yaml, set(declared))
    except RegistryError as exc:
        raise CronSyncError(f"sources.yaml rejected, crontab left unchanged: {exc}") from exc

    block = _render_block(sources, jobs, yaml_hash, settings)
    if span is None:
        new_lines = lines + block
    else:
        start, end = span
        new_lines = lines[:start] + block + lines[end + 1 :]
    new_crontab = "\n".join(new_lines) + "\n"
    return SyncResult(crontab=new_crontab, changed=new_crontab != crontab, catalog=catalog_rows(jobs, declared))


def catalog_rows(jobs: list[ContextJob], resolvers: dict[str, Resolver] | None = None) -> tuple[dict, ...]:
    """The catalog: every declared resolver, enabled when its context job is."""
    declared = RESOLVERS if resolvers is None else resolvers
    enabled = {job.resolver for job in jobs if job.enabled}
    return tuple(r.catalog_row(r.id in enabled) for r in sorted(declared.values(), key=lambda r: r.id))


def _block_hash(sources_yaml: str, settings: CronSettings, resolvers: dict[str, Resolver]) -> str:
    # The commands and the declared resolvers are part of the hash, so a block written by
    # an older version of this tool (other commands, no retention line, other resolvers) is
    # rewritten, and the catalog published again, even when the YAML is the same.
    declared = repr(sorted((r.id, r.accepts, r.produces, r.account_platform) for r in resolvers.values()))
    parts = (sources_yaml, settings.job_command, settings.sync_command, settings.retention_command or "",
             settings.context_command or "", declared)
    return hashlib.sha256("\0".join(parts).encode("utf-8")).hexdigest()


def cron_schedule(tick_minutes: int) -> str:
    """Cron expression firing at least every `tick_minutes`.

    Cron can only express periods that divide the hour (or the day), so the tick is
    rounded down to the nearest such period. The job's due check enforces the real
    interval; ticking a little more often only costs a no-op run.
    """
    if tick_minutes < 60:
        step = max(d for d in (1, 2, 3, 4, 5, 6, 10, 12, 15, 20, 30) if d <= tick_minutes)
        return "* * * * *" if step == 1 else f"*/{step} * * * *"
    hours = tick_minutes // 60
    if hours >= 24:
        return "0 0 * * *"
    step = max(d for d in (1, 2, 3, 4, 6, 8, 12) if d <= hours)
    return "0 * * * *" if step == 1 else f"0 */{step} * * *"


def _render_block(sources: list[Source], jobs: list[ContextJob], yaml_hash: str, settings: CronSettings) -> list[str]:
    block = [f"{BEGIN_MARKER} sources-sha256={yaml_hash}", f"* * * * * {settings.sync_command}"]
    if settings.retention_command:
        block.append(f"{RETENTION_SCHEDULE} {settings.retention_command}")
    for source in sources:
        if source.enabled:
            block.append(
                f"{cron_schedule(source.tick_minutes)} {settings.job_command} {shlex.quote(source.id)}"
            )
    if settings.context_command:
        for job in jobs:
            if job.enabled:
                block.append(
                    f"{cron_schedule(job.interval_minutes)} {settings.context_command} {shlex.quote(job.resolver)}"
                )
    block.append(END_MARKER)
    return block


def _find_block(lines: list[str]) -> tuple[int, int] | None:
    begins = [i for i, line in enumerate(lines) if line.startswith(BEGIN_MARKER)]
    ends = [i for i, line in enumerate(lines) if line == END_MARKER]
    if not begins and not ends:
        return None
    if len(begins) != 1 or len(ends) != 1 or ends[0] < begins[0]:
        raise CronSyncError(
            "crontab has a damaged observe-managed block "
            f"({len(begins)} BEGIN, {len(ends)} END markers); fix it by hand, crontab left unchanged"
        )
    return begins[0], ends[0]


# --- CLI: the only part that touches files --------------------------------------------


def bootstrap_crontab(settings: CronSettings) -> str:
    """The crontab for a first start without a valid sources.yaml: just the sync line, so
    fixing the file brings the schedule up. Its hash matches no real file's."""
    block = _render_block([], [], _block_hash("\0no accepted sources.yaml yet", settings, {}),
                          replace(settings, retention_command=None))
    return "\n".join(block) + "\n"


def _replace_file(path: Path, text: str) -> None:
    """Replace ``path`` by rename, so a reader sees the old file or the new one, never half."""
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(text)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(temporary, 0o644)
        os.replace(temporary, path)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise


def default_settings(sources_path: Path, active_path: Path, crontab_path: Path) -> CronSettings:
    # Absolute paths to this environment's scripts, whatever PATH a job starts with. Jobs
    # read the copy of sources.yaml that cron sync accepted, so a typo in the file can't
    # stop the running schedule from polling.
    bin_dir = Path(sys.executable).parent
    return CronSettings(
        job_command=shlex.join([str(bin_dir / "observe-job"), "--sources", str(active_path)]),
        sync_command=shlex.join(
            [str(bin_dir / "observe-cron-sync"), "--sources", str(sources_path), "--crontab", str(crontab_path)]
        ),
        retention_command=shlex.join([str(bin_dir / "observe-retention")]),
        context_command=shlex.join([str(bin_dir / "observe-job"), "--sources", str(active_path), "--context"]),
    )


def publish_catalog(conn, catalog: tuple[dict, ...], now) -> None:
    """Writes the resolver catalog: every declared resolver, the rest removed. One
    transaction, so the pipeline never sees half a catalog."""
    from psycopg.types.json import Jsonb

    with conn.transaction():
        conn.execute("DELETE FROM ingest.context_resolvers WHERE id <> ALL(%s)", ([r["id"] for r in catalog],))
        for row in catalog:
            conn.execute(
                """
                INSERT INTO ingest.context_resolvers (id, accepts, produces, account_platform, enabled, updated_at)
                VALUES (%s, %s, %s, %s, %s, %s)
                ON CONFLICT (id) DO UPDATE SET accepts = EXCLUDED.accepts, produces = EXCLUDED.produces,
                    account_platform = EXCLUDED.account_platform, enabled = EXCLUDED.enabled,
                    updated_at = EXCLUDED.updated_at
                """,
                (row["id"], Jsonb(row["accepts"]), row["produces"], row["account_platform"], row["enabled"], now),
            )


def publish_to_database(catalog: tuple[dict, ...]) -> str | None:
    """Publishes the catalog as the ingestion role; the problem, or None when written."""
    from datetime import datetime, timezone

    import psycopg

    from observe.db import MissingDsnError, connect

    try:
        with connect("ingest", autocommit=True) as conn:
            publish_catalog(conn, catalog, datetime.now(timezone.utc))
    except (MissingDsnError, psycopg.Error) as exc:
        return str(exc)
    return None


def _sync(sources_path: Path, crontab_path: Path, dry_run: bool) -> int:
    active_path = crontab_path.with_name(ACTIVE_SOURCES_NAME)
    settings = default_settings(sources_path, active_path, crontab_path)
    if not dry_run:
        crontab_path.with_name(HEARTBEAT_NAME).touch()
    try:
        current: str | None = crontab_path.read_text(encoding="utf-8")
    except FileNotFoundError:
        current = None

    try:
        sources_yaml = sources_path.read_text(encoding="utf-8")
        result = sync_crontab(sources_yaml, current or "", settings)
    except (OSError, UnicodeDecodeError, CronSyncError) as exc:
        print(f"observe-cron-sync: {exc}", file=sys.stderr)
        if current is None and not dry_run:
            _replace_file(crontab_path, bootstrap_crontab(settings))
            print(f"observe-cron-sync: no earlier crontab: {crontab_path} now only runs cron sync",
                  file=sys.stderr)
        return 1

    if dry_run:
        sys.stdout.write(result.crontab)
        print(f"# dry run: {'would change' if result.changed else 'no change'}", file=sys.stderr)
        return 0
    # The copy goes first: a job started from the new crontab must find the file it names.
    # A crash between the two only means the next sync rewrites the crontab.
    if result.changed or not active_path.exists():
        _replace_file(active_path, sources_yaml)
    if result.changed:
        _replace_file(crontab_path, result.crontab)
    # The catalog, every run (the YAML parsed here was accepted just above).
    try:
        catalog = catalog_rows(parse_context(sources_yaml))
    except RegistryError as exc:  # accepted above, so only a race with an edit lands here
        print(f"observe-cron-sync: resolver catalog not published: {exc}", file=sys.stderr)
        return 1
    problem = publish_to_database(catalog)
    if problem is not None:
        print(f"observe-cron-sync: cannot publish the resolver catalog (the next run tries again): {problem}",
              file=sys.stderr)
        return 1
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="observe-cron-sync", description="Sync the observe-managed crontab block from sources.yaml."
    )
    parser.add_argument("--sources", type=Path, default=Path("config/sources.yaml"), help="path to sources.yaml")
    parser.add_argument("--crontab", type=Path, required=True, help="the crontab file the scheduler runs")
    parser.add_argument(
        "--dry-run", action="store_true", help="print the resulting crontab instead of installing it"
    )
    args = parser.parse_args(argv)

    try:
        return _sync(args.sources.resolve(), args.crontab.resolve(), args.dry_run)
    except OSError as exc:
        print(f"observe-cron-sync: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
