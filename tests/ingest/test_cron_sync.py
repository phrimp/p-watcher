"""Seam 3 (docs/specs/ingestion.md, Testing Decisions): cron sync.

sources.yaml text + existing crontab text -> new crontab text, or an error that
leaves the crontab untouched. The command line works on a crontab file in a temporary folder.
"""

import re
from pathlib import Path
from types import SimpleNamespace

import pytest

from observe.ingest.cron_sync import CronSettings, CronSyncError, sync_crontab
from observe.ingest.cron_sync import main as cron_sync_main

REPO = Path(__file__).resolve().parents[2]
REAL_SOURCES = (REPO / "config" / "sources.yaml").read_text(encoding="utf-8")


def _enabled_lines(text: str) -> int:
    """Job lines the real file asks for: its enabled sources and context jobs."""
    from observe.ingest.registry import parse_context, parse_sources

    return sum(s.enabled for s in parse_sources(text)) + sum(j.enabled for j in parse_context(text))


ENABLED_LINES = _enabled_lines(REAL_SOURCES)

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
        "0 * * * * /opt/observe/bin/observe-job threads.trending.vn\n"
        "*/30 * * * * /opt/observe/bin/observe-job threads.search.city\n"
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
        # scope outside city / national
        ("    trust: community\n    scope: city\n", "    trust: community\n    scope: district\n", "source 'fb.sgct1': field 'scope'"),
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


def test_scope_is_city_only_where_set_and_national_by_default():
    from observe.ingest.registry import load_sources

    sources = {s.id: s for s in load_sources(REPO / "config" / "sources.yaml")}

    # The pipeline's quality gate asks national sources for a hint of the city.
    assert sources["fb.sgct1"].scope == "city"
    assert sources["rss.vnexpress.thoi-su"].scope == "national"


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


# --- the command line: the crontab is a file on the cron-state volume ---------------------


@pytest.fixture
def cron_dirs(tmp_path):
    config = tmp_path / "config"
    state = tmp_path / "cron-state"
    config.mkdir()
    state.mkdir()
    return SimpleNamespace(
        sources=config / "sources.yaml",
        crontab=state / "crontab",
        active=state / "sources.active.yaml",
        heartbeat=state / "heartbeat",
        state=state,
    )


@pytest.fixture(autouse=True)
def published(monkeypatch):
    """The catalogs the command line publishes (no database here: they're recorded)."""
    from observe.ingest import cron_sync

    catalogs: list[tuple[dict, ...]] = []

    def record(catalog):
        catalogs.append(catalog)
        return None

    monkeypatch.setattr(cron_sync, "publish_to_database", record)
    return catalogs


def run_sync(dirs, *extra):
    return cron_sync_main(["--sources", str(dirs.sources), "--crontab", str(dirs.crontab), *extra])


def active_lines(crontab: Path) -> list[str]:
    return [l for l in crontab.read_text("utf-8").splitlines() if l and not l.startswith("#")]


def test_a_valid_file_installs_the_crontab_and_the_jobs_read_the_accepted_copy(cron_dirs):
    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")

    assert run_sync(cron_dirs) == 0

    assert cron_dirs.active.read_text("utf-8") == REAL_SOURCES
    lines = active_lines(cron_dirs.crontab)
    assert lines[0].startswith("* * * * * ")
    assert lines[0].endswith(f"observe-cron-sync --sources {cron_dirs.sources} --crontab {cron_dirs.crontab}")
    assert lines[1].startswith("17 3 * * * ") and lines[1].endswith("observe-retention")
    assert lines[2].startswith("*/10 * * * * ")
    assert lines[2].endswith(f"observe-job --sources {cron_dirs.active} rss.vnexpress.thoi-su")
    assert len(lines) == 2 + ENABLED_LINES  # the sync and retention lines, then the jobs


def test_a_sync_with_nothing_new_leaves_the_file_alone(cron_dirs):
    # An untouched file means no reload: the scheduler watches this file.
    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")
    assert run_sync(cron_dirs) == 0
    before = cron_dirs.crontab.stat()

    assert run_sync(cron_dirs) == 0

    after = cron_dirs.crontab.stat()
    assert (after.st_ino, after.st_mtime_ns) == (before.st_ino, before.st_mtime_ns)


def test_a_change_replaces_the_crontab_by_rename_and_leaves_no_temporary_files(cron_dirs):
    # A rename, so the scheduler never reads half a file and -inotify sees the old file go.
    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")
    assert run_sync(cron_dirs) == 0
    old_inode = cron_dirs.crontab.stat().st_ino
    keep_open = cron_dirs.crontab.open()  # holds the inode, so its number can't be reused
    edited = REAL_SOURCES.replace("interval_minutes: 30\n", "interval_minutes: 60\n")
    cron_dirs.sources.write_text(edited, "utf-8")

    assert run_sync(cron_dirs) == 0
    keep_open.close()

    assert cron_dirs.crontab.stat().st_ino != old_inode
    assert "0 * * * * " in cron_dirs.crontab.read_text("utf-8")
    assert cron_dirs.active.read_text("utf-8") == edited
    assert sorted(p.name for p in cron_dirs.state.iterdir()) == ["crontab", "heartbeat", "sources.active.yaml"]


def test_an_invalid_file_is_reported_and_keeps_the_schedule_and_the_copy_jobs_read(cron_dirs, capsys):
    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")
    assert run_sync(cron_dirs) == 0
    crontab_before = cron_dirs.crontab.read_text("utf-8")
    inode_before = cron_dirs.crontab.stat().st_ino
    cron_dirs.sources.write_text("sources: [\n", "utf-8")

    assert run_sync(cron_dirs) == 1

    assert "not valid YAML" in capsys.readouterr().err
    assert cron_dirs.crontab.read_text("utf-8") == crontab_before
    assert cron_dirs.crontab.stat().st_ino == inode_before
    assert cron_dirs.active.read_text("utf-8") == REAL_SOURCES


def test_a_lost_copy_is_written_again_even_when_the_crontab_is_current(cron_dirs):
    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")
    assert run_sync(cron_dirs) == 0
    cron_dirs.active.unlink()

    assert run_sync(cron_dirs) == 0

    assert cron_dirs.active.read_text("utf-8") == REAL_SOURCES


@pytest.mark.parametrize("broken", ["invalid", "missing"])
def test_with_a_bad_file_and_no_crontab_only_the_sync_line_is_installed_and_fixing_recovers(
    cron_dirs, capsys, broken
):
    if broken == "invalid":
        cron_dirs.sources.write_text("sources: [\n", "utf-8")

    assert run_sync(cron_dirs) == 1

    assert capsys.readouterr().err != ""
    lines = active_lines(cron_dirs.crontab)
    assert len(lines) == 1
    assert lines[0].startswith("* * * * * ")
    assert lines[0].endswith(f"observe-cron-sync --sources {cron_dirs.sources} --crontab {cron_dirs.crontab}")
    assert not cron_dirs.active.exists()

    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")
    assert run_sync(cron_dirs) == 0

    assert len(active_lines(cron_dirs.crontab)) == 2 + ENABLED_LINES
    assert cron_dirs.crontab.read_text("utf-8").count("# BEGIN observe-managed") == 1


def test_a_missing_file_with_a_crontab_keeps_it(cron_dirs, capsys):
    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")
    assert run_sync(cron_dirs) == 0
    before = cron_dirs.crontab.read_text("utf-8")
    cron_dirs.sources.unlink()

    assert run_sync(cron_dirs) == 1

    assert capsys.readouterr().err != ""
    assert cron_dirs.crontab.read_text("utf-8") == before


def test_every_sync_records_a_heartbeat_even_when_the_file_is_invalid(cron_dirs):
    # The container's health check reads it: the scheduler is alive and still ticking.
    cron_dirs.sources.write_text("sources: [\n", "utf-8")

    assert run_sync(cron_dirs) == 1

    assert cron_dirs.heartbeat.exists()


def test_a_dry_run_prints_the_crontab_and_writes_nothing(cron_dirs, capsys):
    cron_dirs.sources.write_text(REAL_SOURCES, "utf-8")

    assert run_sync(cron_dirs, "--dry-run") == 0

    assert "observe-job" in capsys.readouterr().out
    assert list(cron_dirs.state.iterdir()) == []


# --- context jobs and the resolver catalog (docs/specs/context-requests.md) ---------------

from observe.ingest.resolvers import Resolver  # noqa: E402

DECLARED = {
    "article": Resolver("article", ({"url": {"hosts": ["*"], "except": ["*.facebook.com"]}},),
                        ("article",), None),
    "facebook": Resolver("facebook", ({"post": ["facebook_page", "facebook_group"]},
                                      {"url": {"hosts": ["*.facebook.com"], "except": []}}),
                         ("comments", "post"), "facebook_page"),
}
WITH_CONTEXT = CronSettings(
    job_command=SETTINGS.job_command,
    sync_command=SETTINGS.sync_command,
    context_command="/opt/observe/bin/observe-job --context",
)
CONTEXT_SECTION = """
context:
  - resolver: article
    enabled: true
    interval_minutes: 5
    batch: 20
    timeout_seconds: 300
  - resolver: facebook
    enabled: false
    interval_minutes: 15
    batch: 5
    timeout_seconds: 300
"""


def test_each_enabled_context_job_gets_a_line_and_every_declared_resolver_is_in_the_catalog():
    result = sync_crontab(REAL_SOURCES + CONTEXT_SECTION, HAND_WRITTEN, WITH_CONTEXT, DECLARED)

    lines = result.crontab.splitlines()
    assert "*/5 * * * * /opt/observe/bin/observe-job --context article" in lines
    assert not any("--context facebook" in line for line in lines), "disabled: no line"
    assert [(r["id"], r["enabled"]) for r in result.catalog] == [("article", True), ("facebook", False)]
    assert result.catalog[1]["account_platform"] == "facebook_page"
    assert result.catalog[1]["accepts"][0] == {"post": ["facebook_page", "facebook_group"]}


def test_a_context_entry_for_an_undeclared_resolver_or_with_a_bad_field_keeps_the_old_block():
    good = sync_crontab(REAL_SOURCES + CONTEXT_SECTION, HAND_WRITTEN, WITH_CONTEXT, DECLARED).crontab
    for broken, message in [
        (CONTEXT_SECTION.replace("resolver: article", "resolver: tiktok"), "no such resolver"),
        (CONTEXT_SECTION.replace("batch: 20", "batch: 0"), "'batch': must be a positive integer"),
        (CONTEXT_SECTION.replace("    timeout_seconds: 300\n", "", 1), "'timeout_seconds': missing"),
    ]:
        with pytest.raises(CronSyncError, match=message):
            sync_crontab(REAL_SOURCES + broken, good, WITH_CONTEXT, DECLARED)


def test_the_catalog_is_written_whole_and_old_resolvers_leave(ingest_conn_for_catalog):
    from datetime import datetime, timezone

    from observe.ingest.cron_sync import publish_catalog

    conn = ingest_conn_for_catalog
    now = datetime(2026, 11, 12, tzinfo=timezone.utc)
    publish_catalog(conn, ({"id": "gone", "accepts": [], "produces": [], "account_platform": None,
                            "enabled": True},), now)
    catalog = sync_crontab(REAL_SOURCES + CONTEXT_SECTION, "", WITH_CONTEXT, DECLARED).catalog
    publish_catalog(conn, catalog, now)
    rows = conn.execute("SELECT id, enabled, produces FROM ingest.context_resolvers ORDER BY id").fetchall()
    assert rows == [("article", True, ["article"]), ("facebook", False, ["comments", "post"])]


@pytest.fixture
def ingest_conn_for_catalog(role_conn, admin_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute("TRUNCATE ingest.context_resolvers")
