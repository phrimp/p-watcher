"""Cron sync: sources.yaml -> the tool-managed block of the crontab.

The core (`sync_crontab`) is pure: crontab text in, crontab text out. Lines outside
the managed block are never touched. The block's BEGIN marker stores the sha256 of
the sources.yaml text and the commands it was generated from; when that hash
matches, nothing changes (this is how the every-minute reload stays cheap). Besides
one line per enabled source, the block runs cron sync every minute and, when
configured, payload retention once a day (``RETENTION_SCHEDULE``). Invalid YAML raises
CronSyncError and the caller keeps the old crontab.

The CLI (`observe-cron-sync`) reads the real crontab with `crontab -l` and writes
it with `crontab -`, only when the block changed. `--dry-run` prints instead.
"""

from __future__ import annotations

import argparse
import hashlib
import re
import shlex
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

from observe.ingest.registry import RegistryError, Source, parse_sources

BEGIN_MARKER = "# BEGIN observe-managed block (written by observe-cron-sync, do not edit)"
END_MARKER = "# END observe-managed block"
# Payload retention: once a day, off the hour when most source lines fire.
RETENTION_SCHEDULE = "17 3 * * *"
_BEGIN_RE = re.compile(re.escape(BEGIN_MARKER) + r" sources-sha256=([0-9a-f]{64})$")


class CronSyncError(Exception):
    """The block can't be generated or placed; the existing crontab must be kept."""


@dataclass(frozen=True)
class CronSettings:
    job_command: str  # cron line runs: <job_command> <source_id>
    sync_command: str  # the every-minute cron sync line
    retention_command: str | None = None  # the daily payload retention line, if any


@dataclass(frozen=True)
class SyncResult:
    crontab: str
    changed: bool


def sync_crontab(sources_yaml: str, crontab: str, settings: CronSettings) -> SyncResult:
    yaml_hash = _block_hash(sources_yaml, settings)
    lines = crontab.splitlines()
    span = _find_block(lines)

    if span is not None:
        match = _BEGIN_RE.match(lines[span[0]])
        if match and match.group(1) == yaml_hash:
            return SyncResult(crontab=crontab, changed=False)

    try:
        sources = parse_sources(sources_yaml)
    except RegistryError as exc:
        raise CronSyncError(f"sources.yaml rejected, crontab left unchanged: {exc}") from exc

    block = _render_block(sources, yaml_hash, settings)
    if span is None:
        new_lines = lines + block
    else:
        start, end = span
        new_lines = lines[:start] + block + lines[end + 1 :]
    new_crontab = "\n".join(new_lines) + "\n"
    return SyncResult(crontab=new_crontab, changed=new_crontab != crontab)


def _block_hash(sources_yaml: str, settings: CronSettings) -> str:
    # The commands are part of the hash, so a block written by an older version of this
    # tool (other commands, no retention line) is rewritten even when the YAML is the same.
    parts = (sources_yaml, settings.job_command, settings.sync_command, settings.retention_command or "")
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


def _render_block(sources: list[Source], yaml_hash: str, settings: CronSettings) -> list[str]:
    block = [f"{BEGIN_MARKER} sources-sha256={yaml_hash}", f"* * * * * {settings.sync_command}"]
    if settings.retention_command:
        block.append(f"{RETENTION_SCHEDULE} {settings.retention_command}")
    for source in sources:
        if source.enabled:
            block.append(
                f"{cron_schedule(source.tick_minutes)} {settings.job_command} {shlex.quote(source.id)}"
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


# --- CLI: the only part that touches the real crontab -----------------------------


def _run_crontab(args: list[str], stdin: str | None = None) -> subprocess.CompletedProcess[str]:
    try:
        return subprocess.run(["crontab", *args], input=stdin, capture_output=True, text=True, check=False)
    except FileNotFoundError as exc:
        raise CronSyncError("the 'crontab' command is not installed (install cronie or cron)") from exc


def _read_crontab() -> str:
    proc = _run_crontab(["-l"])
    if proc.returncode == 0:
        return proc.stdout
    if "no crontab for" in proc.stderr:
        return ""
    raise CronSyncError(f"crontab -l failed (exit {proc.returncode}): {proc.stderr.strip()}")


def _write_crontab(text: str) -> None:
    proc = _run_crontab(["-"], stdin=text)
    if proc.returncode != 0:
        raise CronSyncError(f"crontab - failed (exit {proc.returncode}): {proc.stderr.strip()}")


def default_settings(sources_path: Path) -> CronSettings:
    # cron runs with a minimal PATH and $HOME as working directory, so use absolute
    # paths to this venv's scripts and to sources.yaml.
    bin_dir = Path(sys.executable).parent
    return CronSettings(
        job_command=" ".join(
            shlex.quote(part)
            for part in (str(bin_dir / "observe-job"), "--sources", str(sources_path.resolve()))
        ),
        sync_command=" ".join(
            shlex.quote(part)
            for part in (str(bin_dir / "observe-cron-sync"), "--sources", str(sources_path.resolve()))
        ),
        retention_command=" ".join(
            shlex.quote(part)
            for part in (str(bin_dir / "observe-retention"), "--sources", str(sources_path.resolve()))
        ),
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="observe-cron-sync", description="Sync the observe-managed crontab block from sources.yaml."
    )
    parser.add_argument("--sources", type=Path, default=Path("sources.yaml"), help="path to sources.yaml")
    parser.add_argument(
        "--dry-run", action="store_true", help="print the resulting crontab instead of installing it"
    )
    args = parser.parse_args(argv)

    try:
        sources_yaml = args.sources.read_text(encoding="utf-8")
        result = sync_crontab(sources_yaml, _read_crontab(), default_settings(args.sources))
        if args.dry_run:
            sys.stdout.write(result.crontab)
            print(f"# dry run: {'would change' if result.changed else 'no change'}", file=sys.stderr)
        elif result.changed:
            _write_crontab(result.crontab)
    except (OSError, CronSyncError) as exc:
        print(f"observe-cron-sync: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
