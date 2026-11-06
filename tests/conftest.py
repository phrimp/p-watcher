"""Shared database fixture: a fresh, uniquely named, migrated database per test session.

The database lives in the compose Postgres (``make db-up``). The admin DSN comes from
``DATABASE_ADMIN_URL`` (default: the local compose database). Migrations are applied
with the pinned dbmate image, as ``make db-migrate`` does.

Fixtures:
- ``migrated_db``: dict with ``name`` and ``admin_url`` of the session database.
- ``admin_conn``: superuser connection to it (autocommit).
- ``role_conn``: factory, ``role_conn("read_reader")`` returns a connection acting as
  that group role (``SET ROLE``), so privileges are checked as for its login members.
"""

from __future__ import annotations

import subprocess
import uuid
from pathlib import Path
from urllib.parse import urlsplit, urlunsplit

import psycopg
import pytest
from psycopg import sql

from observe.db import dsn

REPO_ROOT = Path(__file__).resolve().parent.parent
MIGRATIONS_DIR = REPO_ROOT / "db" / "migrations"
DBMATE_IMAGE = "ghcr.io/amacneil/dbmate:2.26.0"
GROUP_ROLES = ("ingest_writer", "pipeline_writer", "read_reader")


def _with_database(url: str, name: str) -> str:
    return urlunsplit(urlsplit(url)._replace(path=f"/{name}"))


def _run_dbmate(db_url: str, *args: str) -> None:
    cmd = [
        "docker", "run", "--rm", "--network", "host",
        "-v", f"{MIGRATIONS_DIR}:/db/migrations:ro",
        DBMATE_IMAGE,
        "--url", db_url, "--migrations-dir", "/db/migrations", "--no-dump-schema",
        *args,
    ]
    result = subprocess.run(cmd, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(
            f"dbmate {' '.join(args)} failed (exit {result.returncode}):\n"
            f"stdout:\n{result.stdout}\nstderr:\n{result.stderr}"
        )


@pytest.fixture(scope="session")
def migrated_db():
    admin_url = dsn("admin")
    try:
        admin = psycopg.connect(admin_url, autocommit=True, connect_timeout=3)
    except psycopg.OperationalError as exc:
        pytest.skip(
            f"compose database not reachable at DATABASE_ADMIN_URL ({exc}); "
            "start it with `make db-up`"
        )
    name = f"observe_test_{uuid.uuid4().hex[:12]}"
    with admin:
        admin.execute(sql.SQL("CREATE DATABASE {}").format(sql.Identifier(name)))
        try:
            db_url = _with_database(admin_url, name)
            _run_dbmate(db_url, "up")
            yield {"name": name, "admin_url": db_url}
        finally:
            admin.execute(
                sql.SQL("DROP DATABASE IF EXISTS {} WITH (FORCE)").format(sql.Identifier(name))
            )


@pytest.fixture
def admin_conn(migrated_db):
    with psycopg.connect(migrated_db["admin_url"], autocommit=True) as conn:
        yield conn


@pytest.fixture
def role_conn(migrated_db):
    opened: list[psycopg.Connection] = []

    def _connect(role: str) -> psycopg.Connection:
        if role not in GROUP_ROLES:
            raise ValueError(f"unknown group role {role!r}; expected one of {GROUP_ROLES}")
        conn = psycopg.connect(migrated_db["admin_url"], autocommit=True)
        opened.append(conn)
        conn.execute(sql.SQL("SET ROLE {}").format(sql.Identifier(role)))
        return conn

    yield _connect
    for conn in opened:
        conn.close()
