"""Seam: the migrated database, ingest schema (ingestion spec, "Schema").

Tests act through SQL as the owning roles would: ingest_writer for the job runner and
ingest, pipeline_writer for the pipeline's signals, read_reader for the Go server.
Item values come from the committed corpus: the VnExpress thoi-su recording
(rss-vnexpress-20261106) and the VTV24 timeline recording (facebook_page-tintucvtv24-20261104).
"""

import json
import xml.etree.ElementTree as ET

import psycopg
import pytest
from psycopg import sql

from observe import corpus


def _vne_item_xml() -> ET.Element:
    """The '...5140731' item of the VnExpress recording (published 2026-11-04 15:22:46 +0700)."""
    path = corpus.committed().fixture("rss-vnexpress-20261106").path
    for item in ET.parse(path).getroot().iter("item"):
        if item.findtext("link", "").endswith("-5140731.html"):
            return item
    raise AssertionError(f"item 5140731 not in {path}")


_VNE = _vne_item_xml()
VNE_URL = _VNE.findtext("link")
VNE_TITLE = _VNE.findtext("title")
# The description is "<a><img></a></br>" + the summary text.
VNE_TEXT = _VNE.findtext("description").split("</br>", 1)[1]
VNE_PAYLOAD = json.dumps({"xml": ET.tostring(_VNE, encoding="unicode")}, ensure_ascii=False)

INSERT_ITEM = """
    INSERT INTO ingest.raw_items (
        schema_version, source_id, item_kind, external_id, parent_external_id, url,
        title, text, published_at, published_at_estimated, author_label, engagement,
        media_urls, fetched_at, payload, content_hash, version
    ) VALUES (
        1, %(source_id)s, %(item_kind)s, %(external_id)s, %(parent)s, %(url)s,
        %(title)s, %(text)s, '2026-11-04T15:22:46+07:00', false, 'VnExpress',
        %(engagement)s, '{}', '2026-11-04T08:30:00Z', %(payload)s, %(hash)s, %(version)s
    ) RETURNING id
"""


def vne_item(**overrides):
    item = {
        "source_id": "rss.vnexpress.thoi-su",
        "item_kind": "post",
        "external_id": VNE_URL,
        "parent": None,
        "url": VNE_URL,
        "title": VNE_TITLE,
        "text": VNE_TEXT,
        "engagement": json.dumps({}),
        "payload": VNE_PAYLOAD,
        "hash": "hash-v1",
        "version": 1,
    }
    item.update(overrides)
    return item


@pytest.fixture
def clean_ingest(admin_conn):
    yield
    admin_conn.execute(
        "TRUNCATE ingest.context_requests, ingest.raw_items, ingest.ingest_errors,"
        " ingest.account_leases, ingest.accounts, ingest.fetch_runs, ingest.source_state"
        " RESTART IDENTITY CASCADE"
    )


@pytest.fixture
def ingest(clean_ingest, role_conn):
    return role_conn("ingest_writer")


def test_same_content_hash_is_one_row_and_a_changed_hash_is_the_next_version(ingest):
    ingest.execute(INSERT_ITEM, vne_item())
    with pytest.raises(psycopg.errors.UniqueViolation):
        ingest.execute(INSERT_ITEM, vne_item(version=2))

    ingest.execute(INSERT_ITEM, vne_item(hash="hash-v2", title=VNE_TITLE + " (sửa)", version=2))
    with pytest.raises(psycopg.errors.UniqueViolation):
        ingest.execute(INSERT_ITEM, vne_item(hash="hash-v3", version=2))

    rows = ingest.execute(
        "SELECT version, content_hash FROM ingest.raw_items"
        " WHERE source_id = 'rss.vnexpress.thoi-su' AND external_id = %s ORDER BY version",
        (VNE_URL,),
    ).fetchall()
    assert rows == [(1, "hash-v1"), (2, "hash-v2")]


def test_engagement_updates_the_existing_version_in_place(ingest):
    item_id = ingest.execute(INSERT_ITEM, vne_item()).fetchone()[0]

    ingest.execute(
        "UPDATE ingest.raw_items SET engagement = %s, fetched_at = '2026-11-04T09:00:00Z'"
        " WHERE source_id = 'rss.vnexpress.thoi-su' AND external_id = %s"
        " AND content_hash = 'hash-v1'",
        (json.dumps({"comments": 12}), VNE_URL),
    )

    rows = ingest.execute(
        "SELECT id, version, engagement, fetched_at FROM ingest.raw_items"
    ).fetchall()
    assert len(rows) == 1
    assert rows[0][:3] == (item_id, 1, {"comments": 12})
    assert rows[0][3].isoformat() == "2026-11-04T09:00:00+00:00"


def _vtv24_post() -> dict:
    """The first post of the VTV24 timeline recording (corpus facebook_page-tintucvtv24-20261104)."""
    path = corpus.committed().fixture("facebook_page-tintucvtv24-20261104").path
    post = json.loads(path.read_text(encoding="utf-8"))["posts"][0]
    assert post["id"] == "1473668871635646"
    return vne_item(
        source_id="fb.tintucvtv24",
        external_id=post["id"],
        url=post["url"],
        title=None,
        text=post["text"],
        payload=json.dumps(post, ensure_ascii=False),
    )


VTV24_POST = _vtv24_post()


def test_a_comment_names_its_parent_and_any_context_may(ingest):
    ingest.execute(INSERT_ITEM, VTV24_POST)
    with pytest.raises(psycopg.errors.CheckViolation):
        ingest.execute(INSERT_ITEM, {**VTV24_POST, "external_id": "c1", "item_kind": "comment"})
    with pytest.raises(psycopg.errors.CheckViolation):
        ingest.execute(INSERT_ITEM, {**VTV24_POST, "external_id": "x1", "item_kind": "video"})
    # A post or an article a resolver fetched for an item is that item's context.
    ingest.execute(INSERT_ITEM, {**VTV24_POST, "external_id": "p2", "parent": "1473668871635646"})
    ingest.execute(
        INSERT_ITEM,
        {**VTV24_POST, "external_id": "https://vtv.vn/a.htm", "item_kind": "article",
         "parent": "1473668871635646"},
    )

    ingest.execute(
        INSERT_ITEM,
        {**VTV24_POST, "external_id": "c1", "item_kind": "comment", "parent": "1473668871635646"},
    )
    assert ingest.execute(
        "SELECT external_id FROM ingest.raw_items"
        " WHERE source_id = 'fb.tintucvtv24' AND parent_external_id = '1473668871635646'"
    ).fetchall() == [("p2",), ("https://vtv.vn/a.htm",), ("c1",)]


def add_accounts(conn, *labels, platform="facebook"):
    for label in labels:
        conn.execute(
            "INSERT INTO ingest.accounts (platform, label, credential_ref, hourly_budget)"
            " VALUES (%s, %s, %s, 30)",
            (platform, label, f"secrets/fb_cookies_{label}.json"),
        )


CLAIM_ACCOUNT = """
    SELECT label FROM ingest.accounts
    WHERE platform = 'facebook' AND state = 'active'
    ORDER BY id LIMIT 1
    FOR UPDATE SKIP LOCKED
"""


def test_concurrent_jobs_claim_different_accounts(ingest, role_conn):
    add_accounts(ingest, "acc1", "acc2")
    job_a, job_b = role_conn("ingest_writer"), role_conn("ingest_writer")

    with job_a.transaction():
        assert job_a.execute(CLAIM_ACCOUNT).fetchone() == ("acc1",)
        with job_b.transaction():
            assert job_b.execute(CLAIM_ACCOUNT).fetchone() == ("acc2",)
            with role_conn("ingest_writer").transaction() as tx:
                assert tx.connection.execute(CLAIM_ACCOUNT).fetchone() is None


LEASE = """
    INSERT INTO ingest.account_leases (account_id, source_id, expires_at)
    SELECT id, %s, now() + interval '10 minutes' FROM ingest.accounts WHERE label = %s
    RETURNING id
"""


def test_an_account_has_at_most_one_open_lease(ingest):
    add_accounts(ingest, "acc1")
    lease_id = ingest.execute(LEASE, ("fb.tintucvtv24", "acc1")).fetchone()[0]
    with pytest.raises(psycopg.errors.UniqueViolation):
        ingest.execute(LEASE, ("fb.thongtinchinhphu", "acc1"))

    ingest.execute(
        "UPDATE ingest.account_leases SET released_at = now() WHERE id = %s", (lease_id,)
    )
    ingest.execute(LEASE, ("fb.thongtinchinhphu", "acc1"))


def test_account_and_run_states_are_limited_to_the_spec_values(ingest):
    with pytest.raises(psycopg.errors.CheckViolation):
        ingest.execute(
            "INSERT INTO ingest.accounts (platform, label, credential_ref, hourly_budget, state)"
            " VALUES ('facebook', 'acc1', 'secrets/a.json', 30, 'banned')"
        )
    with pytest.raises(psycopg.errors.CheckViolation):
        ingest.execute(
            "INSERT INTO ingest.fetch_runs (source_id, started_at, finished_at, outcome)"
            " VALUES ('rss.nld.thoi-su', now(), now(), 'timeout')"
        )

    run_id = ingest.execute(
        "INSERT INTO ingest.fetch_runs (source_id, started_at, finished_at, exit_code,"
        " outcome, items_seen, items_invalid, error)"
        " VALUES ('rss.nld.thoi-su', now(), now(), 4, 'failed', 0, 0, 'source unavailable')"
        " RETURNING id"
    ).fetchone()[0]
    ingest.execute(
        "INSERT INTO ingest.ingest_errors (run_id, source_id, raw_content, reason)"
        " VALUES (%s, 'rss.nld.thoi-su', '', 'empty response')",
        (run_id,),
    )


def seed_source_and_item(ingest):
    ingest.execute(
        "INSERT INTO ingest.source_state (source_id, next_due_at, cursor)"
        " VALUES ('fb.tintucvtv24', '2026-11-04T08:00:00Z', 'cursor-1')"
    )
    return ingest.execute(INSERT_ITEM, VTV24_POST).fetchone()[0]


def test_pipeline_reads_the_inbox_and_writes_only_its_two_signals(ingest, role_conn):
    item_id = seed_source_and_item(ingest)
    pipeline = role_conn("pipeline_writer")

    assert pipeline.execute(
        "SELECT external_id FROM ingest.raw_items WHERE id = %s", (item_id,)
    ).fetchall() == [("1473668871635646",)]
    pipeline.execute(
        "UPDATE ingest.source_state SET hot_until = '2026-11-04T12:00:00Z'"
        " WHERE source_id = 'fb.tintucvtv24'"
    )
    pipeline.execute(
        "INSERT INTO ingest.context_requests (raw_item_id, round, resolver, targets, requested_at)"
        " VALUES (%s, 0, 'article', '[]', now())",
        (item_id,),
    )
    # Ingestion answers it; the pipeline acknowledges the answer.
    ingest.execute("UPDATE ingest.context_requests SET state = 'answered', answer = '{}',"
                   " answered_at = now() WHERE raw_item_id = %s", (item_id,))
    pipeline.execute("UPDATE ingest.context_requests SET state = 'acknowledged',"
                     " acknowledged_at = now() WHERE raw_item_id = %s", (item_id,))

    state = ingest.execute(
        "SELECT hot_until, cursor FROM ingest.source_state WHERE source_id = 'fb.tintucvtv24'"
    ).fetchone()
    assert state[0].isoformat() == "2026-11-04T12:00:00+00:00"
    assert state[1] == "cursor-1"
    assert ingest.execute(
        "SELECT raw_item_id, state FROM ingest.context_requests"
    ).fetchall() == [(item_id, "acknowledged")]


@pytest.mark.parametrize(
    "statement",
    [
        "UPDATE ingest.raw_items SET text = 'x'",
        "DELETE FROM ingest.raw_items",
        "SELECT id FROM ingest.raw_items FOR UPDATE SKIP LOCKED",
        "UPDATE ingest.source_state SET next_due_at = now()",
        "UPDATE ingest.source_state SET cursor = 'forged'",
        "SELECT cursor FROM ingest.source_state",
        "INSERT INTO ingest.source_state (source_id) VALUES ('fb.new')",
        "UPDATE ingest.context_requests SET answer = '{}'",
        "UPDATE ingest.context_requests SET attempts = 9",
        "DELETE FROM ingest.context_requests",
        "INSERT INTO ingest.context_resolvers (id, accepts, produces, enabled, updated_at)"
        " VALUES ('x', '[]', '{}', true, now())",
        "SELECT * FROM ingest.accounts",
        "SELECT * FROM ingest.account_leases",
        "SELECT * FROM ingest.fetch_runs",
        "SELECT * FROM ingest.fetch_attempts",
        "SELECT * FROM ingest.ingest_errors",
        "INSERT INTO ingest.ingest_errors (source_id, raw_content, reason) VALUES ('a', 'b', 'c')",
    ],
)
def test_pipeline_is_denied_everything_else_in_ingest(ingest, role_conn, statement):
    seed_source_and_item(ingest)
    with pytest.raises(psycopg.errors.InsufficientPrivilege):
        role_conn("pipeline_writer").execute(statement)


@pytest.mark.parametrize(
    "table",
    [
        "raw_items", "ingest_errors", "source_state", "accounts", "account_leases",
        "fetch_runs", "fetch_attempts", "context_requests", "context_resolvers", "alerts",
    ],
)
def test_server_role_cannot_read_any_ingest_table(clean_ingest, role_conn, table):
    with pytest.raises(psycopg.errors.InsufficientPrivilege):
        role_conn("read_reader").execute(f"SELECT * FROM ingest.{table}")


def test_the_ingest_migration_rolls_back_and_forward_on_a_clean_database(migrated_db):
    # A second disposable database, so the session database stays migrated.
    from conftest import MIGRATIONS_DIR, _run_dbmate, _with_database

    name = f"{migrated_db['name']}_rb"
    admin_url = _with_database(migrated_db["admin_url"], "postgres")
    with psycopg.connect(admin_url, autocommit=True) as admin:
        admin.execute(sql.SQL("CREATE DATABASE {}").format(sql.Identifier(name)))
        try:
            url = _with_database(admin_url, name)
            _run_dbmate(url, "up")
            # Newest first, down to (and including) the ingest schema migration; later
            # tickets add migrations on top, so count them instead of hard-coding them.
            migrations = sorted(p.name for p in MIGRATIONS_DIR.glob("*.sql"))
            ingest_index = migrations.index("20261106010000_ingest_schema.sql")
            for _ in migrations[ingest_index:]:
                _run_dbmate(url, "rollback")
            with psycopg.connect(url) as conn:
                assert conn.execute(
                    "SELECT count(*) FROM pg_tables WHERE schemaname = 'ingest'"
                ).fetchone() == (0,)
            _run_dbmate(url, "up")
            with psycopg.connect(url) as conn:
                tables = {
                    row[0]
                    for row in conn.execute(
                        "SELECT tablename FROM pg_tables WHERE schemaname = 'ingest'"
                    )
                }
            assert tables == {
                "raw_items", "ingest_errors", "source_state", "accounts", "account_leases",
                "fetch_runs", "fetch_attempts", "context_requests", "context_resolvers", "alerts",
            }
        finally:
            admin.execute(
                sql.SQL("DROP DATABASE IF EXISTS {} WITH (FORCE)").format(sql.Identifier(name))
            )
