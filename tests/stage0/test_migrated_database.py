"""Seam: the migrated database (schemas, extension, group-role privileges).

Later migrations add the real tables; here a probe table per schema stands in for
"any future object", created the way those migrations will create them (by the
migration superuser), so the default privileges are what's under test. The read view
is created by pipeline_writer, which owns the read schema (system spec).
"""

import psycopg
import pytest


@pytest.fixture
def probe_objects(admin_conn, role_conn):
    admin_conn.execute("CREATE TABLE ingest.s0_probe (id int PRIMARY KEY)")
    admin_conn.execute("CREATE TABLE pipeline.s0_probe (id int PRIMARY KEY)")
    admin_conn.execute("INSERT INTO pipeline.s0_probe VALUES (1)")
    role_conn("pipeline_writer").execute(
        "CREATE VIEW read.s0_probe_v1 AS SELECT id FROM pipeline.s0_probe"
    )
    yield
    admin_conn.execute("DROP VIEW read.s0_probe_v1")
    admin_conn.execute("DROP TABLE pipeline.s0_probe")
    admin_conn.execute("DROP TABLE ingest.s0_probe")


def test_read_reader_reads_only_the_read_schema(probe_objects, role_conn):
    reader = role_conn("read_reader")

    assert reader.execute("SELECT id FROM read.s0_probe_v1").fetchall() == [(1,)]
    for table in ("ingest.s0_probe", "pipeline.s0_probe"):
        with pytest.raises(psycopg.errors.InsufficientPrivilege):
            reader.execute(f"SELECT * FROM {table}")


def test_schemas_and_postgis_exist(admin_conn):
    schemas = {
        row[0]
        for row in admin_conn.execute("SELECT schema_name FROM information_schema.schemata")
    }
    assert {"ingest", "pipeline", "read"} <= schemas

    point = admin_conn.execute(
        "SELECT ST_AsText(ST_SetSRID(ST_MakePoint(106.718, 10.793), 4326))"
    ).fetchone()[0]
    assert point == "POINT(106.718 10.793)"


def test_ingest_writer_writes_ingest_but_not_pipeline(probe_objects, role_conn):
    writer = role_conn("ingest_writer")

    writer.execute("INSERT INTO ingest.s0_probe VALUES (7)")
    assert writer.execute("SELECT id FROM ingest.s0_probe").fetchall() == [(7,)]
    with pytest.raises(psycopg.errors.InsufficientPrivilege):
        writer.execute("INSERT INTO pipeline.s0_probe VALUES (2)")
    with pytest.raises(psycopg.errors.InsufficientPrivilege):
        writer.execute("CREATE TABLE pipeline.s0_intruder (id int)")
