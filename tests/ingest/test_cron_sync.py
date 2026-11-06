"""Seam 3 (docs/specs/ingestion.md, Testing Decisions): cron sync.

sources.yaml text + existing crontab text -> new crontab text, or an error that
leaves the crontab untouched. Never touches a real crontab.
"""

import re
from pathlib import Path

import pytest

from observe.ingest.cron_sync import CronSettings, CronSyncError, sync_crontab

REPO = Path(__file__).resolve().parents[2]
REAL_SOURCES = (REPO / "sources.yaml").read_text(encoding="utf-8")

SETTINGS = CronSettings(
    job_command="/opt/observe/bin/observe-job",
    sync_command="/opt/observe/bin/observe-cron-sync --sources /srv/observe/sources.yaml",
)

HAND_WRITTEN = "MAILTO=ops@example.org\n15 3 * * * /usr/local/bin/backup.sh\n"

HASH_RE = re.compile(r"sources-sha256=[0-9a-f]{64}")


def without_hash(text: str) -> str:
    return HASH_RE.sub("sources-sha256=<hash>", text)


def test_real_sources_yaml_generates_expected_block_after_hand_written_lines():
    result = sync_crontab(REAL_SOURCES, HAND_WRITTEN, SETTINGS)

    assert result.changed
    assert without_hash(result.crontab) == (
        "MAILTO=ops@example.org\n"
        "15 3 * * * /usr/local/bin/backup.sh\n"
        "# BEGIN observe-managed block (written by observe-cron-sync, do not edit) sources-sha256=<hash>\n"
        "* * * * * /opt/observe/bin/observe-cron-sync --sources /srv/observe/sources.yaml\n"
        "*/10 * * * * /opt/observe/bin/observe-job rss.vnexpress.thoi-su\n"
        "*/10 * * * * /opt/observe/bin/observe-job rss.tuoitre.thoi-su\n"
        "*/10 * * * * /opt/observe/bin/observe-job rss.thanhnien.thoi-su\n"
        "*/10 * * * * /opt/observe/bin/observe-job rss.nld.thoi-su\n"
        "*/10 * * * * /opt/observe/bin/observe-job rss.sggp.thoi-su\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.tintucvtv24\n"
        "*/30 * * * * /opt/observe/bin/observe-job fb.thongtinchinhphu\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.cauduongvietnam\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.sgct1\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.atgt-vhgt\n"
        "# END observe-managed block\n"
    )
