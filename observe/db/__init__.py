"""Database connections for each part, with DSNs read from the environment.

Each part connects as its own login user (dev users: ``make db-users``), which is a
member of one group role created by the migrations:

| part       | env var                 | group role        |
|------------|-------------------------|-------------------|
| ingest     | DATABASE_INGEST_URL     | ingest_writer     |
| pipeline   | DATABASE_PIPELINE_URL   | pipeline_writer   |
| server     | DATABASE_SERVER_URL     | read_reader       |
| admin      | DATABASE_ADMIN_URL      | (superuser: migrations, tests, dev setup) |
"""

from __future__ import annotations

import os
from collections.abc import Mapping
from typing import Any

import psycopg

DEFAULT_ADMIN_URL = "postgres://postgres:postgres@postgres:5432/postgres?sslmode=disable"

DSN_ENV = {
    "ingest": "DATABASE_INGEST_URL",
    "pipeline": "DATABASE_PIPELINE_URL",
    "server": "DATABASE_SERVER_URL",
    "admin": "DATABASE_ADMIN_URL",
}


class MissingDsnError(RuntimeError):
    """The environment has no DSN for the requested part."""


def dsn(part: str, env: Mapping[str, str] | None = None) -> str:
    """Return the DSN for ``part`` from ``env`` (default: ``os.environ``).

    Only ``admin`` has a default (the Compose service `postgres`); the other parts must be
    configured explicitly so a part never silently connects with the wrong role.
    """
    if part not in DSN_ENV:
        raise ValueError(f"unknown database part {part!r}; expected one of {sorted(DSN_ENV)}")
    env = os.environ if env is None else env
    name = DSN_ENV[part]
    value = env.get(name, "").strip()
    if value:
        return value
    if part == "admin":
        return DEFAULT_ADMIN_URL
    raise MissingDsnError(f"{name} is not set; it is required to connect as the {part} part")


def connect(part: str, *, env: Mapping[str, str] | None = None, **kwargs: Any) -> psycopg.Connection:
    """Open a psycopg connection for ``part``. Extra kwargs go to ``psycopg.connect``.

    Containers keep the password out of the URL: ``<URL variable>`` without ``_URL`` plus
    ``_PASSWORD_FILE`` names a mounted secret file (``DATABASE_INGEST_PASSWORD_FILE``), and
    any bytes are safe in it. A file that is named but unreadable raises ``OSError``.
    """
    url = dsn(part, env)
    environment = os.environ if env is None else env
    secret = environment.get(DSN_ENV[part].removesuffix("_URL") + "_PASSWORD_FILE", "").strip()
    if secret:
        with open(secret, encoding="utf-8") as handle:
            kwargs["password"] = handle.read().rstrip("\r\n")
    return psycopg.connect(url, **kwargs)
