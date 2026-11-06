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
        "*/10 * * * * /opt/observe/bin/observe-job rss.sggp.thoi-su\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.tintucvtv24\n"
        "*/30 * * * * /opt/observe/bin/observe-job fb.thongtinchinhphu\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.cauduongvietnam\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.sgct1\n"
        "*/5 * * * * /opt/observe/bin/observe-job fb.atgt-vhgt\n"
        "# END observe-managed block\n"
    )


def test_second_sync_with_same_yaml_changes_nothing_even_if_block_was_edited():
    first = sync_crontab(REAL_SOURCES, HAND_WRITTEN, SETTINGS).crontab
    hand_edited = first.replace("*/30 * * * *", "*/7 * * * *")

    result = sync_crontab(REAL_SOURCES, hand_edited, SETTINGS)

    assert not result.changed
    assert result.crontab == hand_edited


def test_disabling_a_source_removes_its_line_and_keeps_lines_around_the_block():
    first = sync_crontab(REAL_SOURCES, HAND_WRITTEN, SETTINGS).crontab
    crontab = first + "0 4 * * 0 /usr/local/bin/weekly.sh\n"
    edited = REAL_SOURCES.replace(
        "    ref: SGCT1\n    interval_minutes: 10\n    hot_interval_minutes: 5\n    enabled: true\n",
        "    ref: SGCT1\n    interval_minutes: 10\n    hot_interval_minutes: 5\n    enabled: false\n",
    )
    assert edited != REAL_SOURCES

    result = sync_crontab(edited, crontab, SETTINGS)

    assert result.changed
    lines = result.crontab.splitlines()
    assert "*/5 * * * * /opt/observe/bin/observe-job fb.sgct1" not in lines
    assert "*/5 * * * * /opt/observe/bin/observe-job fb.atgt-vhgt" in lines
    assert lines[:2] == HAND_WRITTEN.splitlines()
    assert lines[-1] == "0 4 * * 0 /usr/local/bin/weekly.sh"
    assert sum(line.startswith("# BEGIN observe-managed") for line in lines) == 1
    assert HASH_RE.search(result.crontab).group(0) != HASH_RE.search(first).group(0)


@pytest.mark.parametrize(
    ("old", "new", "message"),
    [
        # YAML syntax error (bad indentation)
        ("  - id: fb.sgct1\n    label:", "  - id: fb.sgct1\n   label:", "not valid YAML"),
        # label present but empty
        ("    label: VTV24\n", "    label: \"\"\n", "source 'fb.tintucvtv24': field 'label'"),
        # typo in a field name
        ("    ref: atgt.vhgt\n", "    reff: atgt.vhgt\n", "source 'fb.atgt-vhgt': field 'ref': missing"),
        # trust outside the pipeline's four levels
        ("    trust: official\n", "    trust: government\n", "source 'fb.thongtinchinhphu': field 'trust'"),
        # unknown platform
        ("    platform: web\n", "    platform: scrapling\n", "source 'web.vovgiaothong': field 'platform'"),
        # interval as a string
        (
            "    ref: thongtinchinhphu\n    interval_minutes: 30\n",
            "    ref: thongtinchinhphu\n    interval_minutes: 30m\n",
            "source 'fb.thongtinchinhphu': field 'interval_minutes'",
        ),
        # hot interval longer than the interval
        (
            "    ref: SGCT1\n    interval_minutes: 10\n    hot_interval_minutes: 5\n",
            "    ref: SGCT1\n    interval_minutes: 10\n    hot_interval_minutes: 15\n",
            "source 'fb.sgct1': field 'hot_interval_minutes'",
        ),
        # duplicate id
        ("  - id: rss.tuoitre.thoi-su\n", "  - id: rss.vnexpress.thoi-su\n", "source 'rss.vnexpress.thoi-su': field 'id': duplicate"),
        # id that would inject into the cron line
        ("  - id: fb.sgct1\n", "  - id: 'fb.sgct1; rm -rf ~'\n", "field 'id'"),
        # enabled as a string
        ("    ref: SGCT1\n    interval_minutes: 10\n    hot_interval_minutes: 5\n    enabled: true\n",
         "    ref: SGCT1\n    interval_minutes: 10\n    hot_interval_minutes: 5\n    enabled: \"yes\"\n",
         "source 'fb.sgct1': field 'enabled'"),
    ],
)
def test_invalid_sources_yaml_is_rejected_with_source_and_field_and_old_block_kept(old, new, message):
    good = sync_crontab(REAL_SOURCES, HAND_WRITTEN, SETTINGS).crontab
    broken = REAL_SOURCES.replace(old, new, 1)
    assert broken != REAL_SOURCES

    with pytest.raises(CronSyncError, match=re.escape(message)):
        sync_crontab(broken, good, SETTINGS)


def test_damaged_managed_block_is_an_error_not_a_second_block():
    good = sync_crontab(REAL_SOURCES, HAND_WRITTEN, SETTINGS).crontab
    damaged = good.replace("# END observe-managed block\n", "")

    with pytest.raises(CronSyncError, match="damaged observe-managed block"):
        sync_crontab(REAL_SOURCES.replace("interval_minutes: 30", "interval_minutes: 60"), damaged, SETTINGS)


def test_ticks_cron_cannot_express_round_down_to_a_more_frequent_schedule():
    # A 25-minute tick fires every 20 min, a 90-minute tick hourly; the job's due
    # check enforces the real interval.
    edited = REAL_SOURCES.replace("interval_minutes: 30\n", "interval_minutes: 25\n").replace(
        "    ref: https://www.sggp.org.vn/rss/thoi-su-2.rss\n    interval_minutes: 20\n    hot_interval_minutes: 10\n",
        "    ref: https://www.sggp.org.vn/rss/thoi-su-2.rss\n    interval_minutes: 90\n",
    )

    lines = sync_crontab(edited, "", SETTINGS).crontab.splitlines()

    assert "*/20 * * * * /opt/observe/bin/observe-job fb.thongtinchinhphu" in lines
    assert "0 * * * * /opt/observe/bin/observe-job rss.sggp.thoi-su" in lines
    assert lines[0].startswith("# BEGIN observe-managed block")


WITH_RETENTION = CronSettings(
    job_command=SETTINGS.job_command,
    sync_command=SETTINGS.sync_command,
    retention_command="/opt/observe/bin/observe-retention --sources /srv/observe/sources.yaml",
)


def test_payload_retention_runs_daily_from_the_managed_block():
    result = sync_crontab(REAL_SOURCES, HAND_WRITTEN, WITH_RETENTION)

    lines = result.crontab.splitlines()
    begin = next(i for i, line in enumerate(lines) if line.startswith("# BEGIN observe-managed"))
    assert lines[begin + 1 : begin + 4] == [
        "* * * * * /opt/observe/bin/observe-cron-sync --sources /srv/observe/sources.yaml",
        "17 3 * * * /opt/observe/bin/observe-retention --sources /srv/observe/sources.yaml",
        "*/10 * * * * /opt/observe/bin/observe-job rss.vnexpress.thoi-su",
    ]


def test_a_block_written_before_retention_existed_is_rewritten_with_the_same_yaml():
    old = sync_crontab(REAL_SOURCES, HAND_WRITTEN, SETTINGS).crontab

    result = sync_crontab(REAL_SOURCES, old, WITH_RETENTION)

    assert result.changed
    assert "17 3 * * * /opt/observe/bin/observe-retention" in result.crontab
    assert result.crontab.count("# BEGIN observe-managed") == 1
