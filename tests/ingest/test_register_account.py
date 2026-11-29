"""Seam: the `observe-register-account` command, read back through the account pool.

The secrets root is passed in: inside a container it is the fixed /secrets mount. The cookie
files hold invented values on purpose: real cookies never go into tests.
"""

from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone

import pytest

from observe.ingest import accounts
from observe.ingest.register_account import main

NOW = datetime(2026, 11, 6, 8, 0, tzinfo=timezone.utc)
SECRET_VALUE = "not-a-real-session-value"


@pytest.fixture
def ingest(admin_conn, role_conn):
    yield role_conn("ingest_writer")
    admin_conn.execute("TRUNCATE ingest.account_leases, ingest.accounts RESTART IDENTITY CASCADE")


@pytest.fixture
def secrets_root(tmp_path, migrated_db, monkeypatch):
    monkeypatch.setenv("DATABASE_INGEST_URL", migrated_db["admin_url"])
    (tmp_path / "facebook").mkdir()
    return tmp_path


def cookie_file(secrets_root, name="burner-1.json"):
    path = secrets_root / "facebook" / name
    path.write_text(json.dumps([{"name": "c_user", "value": SECRET_VALUE}]))
    return path


def register(secrets_root, credentials, *extra, label="burner-1", budget="40"):
    argv = ["--label", label, "--hourly-budget", budget, "--credentials", str(credentials), *extra]
    return main(argv, secrets_root=secrets_root)


def lease(conn):
    return accounts.lease(conn, "facebook_page", "fb.tintucvtv24", now=NOW, duration=timedelta(minutes=7))


def test_a_cookie_file_in_the_mounted_folder_becomes_a_leasable_account(ingest, secrets_root, capsys):
    path = cookie_file(secrets_root)

    assert register(secrets_root, path) == 0

    held = lease(ingest)
    assert held.credential_path == path
    assert held.request_budget == 40
    assert "facebook_page/burner-1" in capsys.readouterr().out


def test_registering_again_with_fresh_cookies_revives_a_dead_account(ingest, secrets_root):
    path = cookie_file(secrets_root)
    assert register(secrets_root, path) == 0
    accounts.report(ingest, lease(ingest), "expired", 1, now=NOW)
    assert lease(ingest) is None

    fresh = cookie_file(secrets_root, "burner-1-fresh.json")
    assert register(secrets_root, fresh, budget="25") == 0

    held = lease(ingest)
    assert held.credential_path == fresh
    row = ingest.execute("SELECT state, last_error, hourly_budget FROM ingest.accounts").fetchone()
    assert row == ("active", None, 25)
    assert ingest.execute("SELECT count(*) FROM ingest.accounts").fetchone() == (1,)


@pytest.mark.parametrize("credentials", [
    "burner-1.json",
    "/etc/passwd",
    "{root}/burner-1.json",
    "{root}/facebook/../burner-1.json",
    "{root}/facebook",
])
def test_a_path_outside_the_mounted_folder_is_refused(ingest, secrets_root, capsys, credentials):
    cookie_file(secrets_root)
    (secrets_root / "burner-1.json").write_text("[1]")

    assert register(secrets_root, credentials.format(root=secrets_root)) == 1

    assert "is not inside" in capsys.readouterr().err
    assert ingest.execute("SELECT count(*) FROM ingest.accounts").fetchone() == (0,)


@pytest.mark.parametrize("content, message", [
    (None, "cannot read"),
    (b"\xff\xfe not text", "is not text"),
    (b"c_user=" + SECRET_VALUE.encode(), "is not valid JSON"),
    (b"[]", "holds no cookies"),
    (json.dumps({"c_user": SECRET_VALUE}).encode(), "is not a list of cookies"),
    (b"true", "is not a list of cookies"),
    (b"[1, \"c_user\"]", "has no cookie with a string name and value"),
    (json.dumps([{"name": "c_user"}]).encode(), "has no cookie with a string name and value"),
    (json.dumps([{"name": 1, "value": SECRET_VALUE}]).encode(), "has no cookie with a string name and value"),
])
def test_a_file_a_job_could_not_use_is_refused_without_quoting_it(ingest, secrets_root, capsys, content, message):
    path = secrets_root / "facebook" / "burner-1.json"
    if content is not None:
        path.write_bytes(content)

    assert register(secrets_root, path) == 1

    err = capsys.readouterr().err
    assert message in err
    assert SECRET_VALUE not in err
    assert ingest.execute("SELECT count(*) FROM ingest.accounts").fetchone() == (0,)


def test_a_budget_that_is_not_positive_is_refused(ingest, secrets_root):
    with pytest.raises(SystemExit) as refused:
        register(secrets_root, cookie_file(secrets_root), budget="0")
    assert refused.value.code == 2


def test_a_raised_budget_can_keep_the_old_one_as_its_fallback(ingest, secrets_root, capsys):
    path = cookie_file(secrets_root)

    assert register(secrets_root, path, "--fallback-budget", "20", budget="120") == 0

    row = ingest.execute("SELECT hourly_budget, fallback_hourly_budget FROM ingest.accounts").fetchone()
    assert row == (120, 20)
    assert "fallback_hourly_budget=20" in capsys.readouterr().out


def test_a_fallback_budget_not_below_the_budget_is_refused(ingest, secrets_root, capsys):
    path = cookie_file(secrets_root)

    assert register(secrets_root, path, "--fallback-budget", "40", budget="40") == 1

    assert "below" in capsys.readouterr().err
    assert ingest.execute("SELECT count(*) FROM ingest.accounts").fetchone() == (0,)


# --- the Threads egress identity (docs/research/threads-integration.md B.4) -----------------


def egress_file(secrets_root, content=b'{"egress": "direct"}', name="egress-default.json"):
    (secrets_root / "threads").mkdir(exist_ok=True)
    path = secrets_root / "threads" / name
    path.write_bytes(content)
    return path


def test_the_threads_egress_becomes_one_account_all_threads_sources_lease(ingest, secrets_root, capsys):
    path = egress_file(secrets_root)

    assert register(secrets_root, path, "--platform", "threads", label="egress-default", budget="60") == 0

    held = accounts.lease(ingest, "threads", "threads.vnexpress", now=NOW, duration=timedelta(minutes=3))
    assert held.credential_path == path and held.request_budget == 60
    assert "threads/egress-default" in capsys.readouterr().out


@pytest.mark.parametrize("content, message", [
    (b"[]", "is not an egress description"),
    (b'{"proxy": "http://user:pass@host:1"}', "is not an egress description"),
    (b'{"egress": "http://user:pass@host:1"}', 'egress must be "direct"'),
    (b"not json", "is not valid JSON"),
])
def test_an_egress_file_a_job_could_not_use_is_refused_without_quoting_it(ingest, secrets_root, capsys, content, message):
    path = egress_file(secrets_root, content)

    assert register(secrets_root, path, "--platform", "threads", label="egress-default") == 1

    err = capsys.readouterr().err
    assert message in err and "user:pass" not in err
    assert ingest.execute("SELECT count(*) FROM ingest.accounts").fetchone() == (0,)


def test_an_egress_file_outside_the_threads_folder_is_refused(ingest, secrets_root, capsys):
    path = secrets_root / "facebook" / "egress.json"
    path.write_text('{"egress": "direct"}')

    assert register(secrets_root, path, "--platform", "threads", label="egress-default") == 1

    assert "is not inside" in capsys.readouterr().err


# --- the Facebook egress identity (docs/specs/facebook-anonymous.md) -----------------------


def test_the_facebook_egress_becomes_the_one_anonymous_account(ingest, secrets_root, capsys):
    (secrets_root / "facebook_anon").mkdir()
    path = secrets_root / "facebook_anon" / "egress-default.json"
    path.write_text('{"egress": "direct"}')

    assert register(secrets_root, path, "--platform", "facebook_anon", label="egress-default", budget="30") == 0

    held = accounts.lease(ingest, "facebook_anon", "fb.tintucvtv24", now=NOW, duration=timedelta(minutes=7))
    assert held.credential_path == path and held.request_budget == 30
    assert "facebook_anon/egress-default" in capsys.readouterr().out
    # Not an account of the logged-in pool.
    assert lease(ingest) is None


def test_a_cookie_file_is_not_a_facebook_egress(ingest, secrets_root, capsys):
    (secrets_root / "facebook_anon").mkdir()
    path = secrets_root / "facebook_anon" / "burner.json"
    path.write_text(json.dumps([{"name": "c_user", "value": SECRET_VALUE}]))

    assert register(secrets_root, path, "--platform", "facebook_anon", label="burner") == 1

    err = capsys.readouterr().err
    assert "is not an egress description" in err and SECRET_VALUE not in err


def test_a_facebook_egress_outside_its_folder_is_refused(ingest, secrets_root, capsys):
    path = egress_file(secrets_root)  # in the threads folder

    assert register(secrets_root, path, "--platform", "facebook_anon", label="egress-default") == 1

    assert "is not inside" in capsys.readouterr().err
