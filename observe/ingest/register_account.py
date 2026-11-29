"""Account registration (ingestion spec, "Account pool"; user story 22).

``observe-register-account --label LABEL --credentials /secrets/facebook/FILE.json
--hourly-budget N [--platform facebook_page]``

``--platform threads`` registers the Threads egress identity
(docs/research/threads-integration.md B.4): the one "account" every Threads source leases,
its credential file ``/secrets/threads/FILE.json`` holding ``{"egress": "direct"}``.
``--platform facebook_anon`` registers the Facebook egress identity the same way
(docs/specs/facebook-anonymous.md): ``/secrets/facebook_anon/FILE.json``, the "account" every
logged-out Facebook read leases before falling back to a ``facebook_page`` account.

Adds an account to the pool, or refreshes an existing one (same platform + label): new
credential path and budget, state back to ``active``. So after replacing an expired
account's cookies, running the same command again revives it.

Runs in the ``ops`` container, connected as the ingest part. Jobs read the file later from
``ingest-cron``, which mounts the same folder at the same path, so the file must be there
now: it has to sit inside the platform's secrets folder and be readable JSON. Error messages
never quote the file's content.
"""

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Sequence
from pathlib import Path, PurePosixPath

import psycopg

from observe.ingest import accounts
from observe.ingest.egress import load_egress

SECRETS_ROOT = Path("/secrets")
# A platform's account pool → its folder under the secrets root (see CHECKS below for each
# pool's file check).
CREDENTIAL_FOLDERS = {"facebook_page": "facebook", "facebook_anon": "facebook_anon", "threads": "threads"}


class CredentialFileError(ValueError):
    """The credential file can't be used by a job."""


def check_credential_file(platform: str, credentials: str, *, secrets_root: Path = SECRETS_ROOT) -> None:
    """Raises CredentialFileError unless a job could use this file for this platform."""
    folder = secrets_root / CREDENTIAL_FOLDERS[platform]
    path = PurePosixPath(credentials)
    if ".." in path.parts or not path.is_relative_to(folder) or path == PurePosixPath(folder):
        raise CredentialFileError(
            f"{credentials!r} is not inside {folder}/, the folder mounted into the jobs"
        )
    CHECKS[platform](credentials)


def check_cookie_file(credentials: str) -> None:
    """A Facebook cookie file the library can load. Raises CredentialFileError."""
    try:
        cookies = json.loads(Path(credentials).read_text("utf-8"))
    except OSError as exc:
        raise CredentialFileError(f"cannot read {credentials}: {exc.strerror}") from exc
    except UnicodeDecodeError as exc:
        raise CredentialFileError(f"{credentials} is not text: export the cookies as JSON") from exc
    except json.JSONDecodeError as exc:
        # The decoder's message holds a position, never the document.
        raise CredentialFileError(f"{credentials} is not valid JSON: {exc}") from exc
    # The shape the Facebook library loads: a list of cookie objects, each with a name and
    # a value. Messages name the rule that failed, never a cookie.
    if not isinstance(cookies, list):
        raise CredentialFileError(
            f"{credentials} is not a list of cookies: export them as a JSON array of objects"
        )
    if not cookies:
        raise CredentialFileError(f"{credentials} holds no cookies")
    if not any(
        isinstance(cookie, dict)
        and isinstance(cookie.get("name"), str)
        and isinstance(cookie.get("value"), str)
        for cookie in cookies
    ):
        raise CredentialFileError(
            f"{credentials} has no cookie with a string name and value"
        )



def check_egress_file(credentials: str) -> None:
    """An egress identity's file (observe.ingest.egress). Raises CredentialFileError."""
    try:
        load_egress(Path(credentials))
    except ValueError as exc:
        raise CredentialFileError(str(exc)) from exc


# Each pool's credential check, by the pool's platform (CREDENTIAL_FOLDERS has the same keys).
CHECKS = {"facebook_page": check_cookie_file, "facebook_anon": check_egress_file, "threads": check_egress_file}

def _positive(text: str) -> int:
    try:
        value = int(text)
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"not a whole number: {text!r}") from exc
    if value <= 0:
        raise argparse.ArgumentTypeError(f"must be above 0: {text!r}")
    return value


def main(argv: Sequence[str] | None = None, *, secrets_root: Path = SECRETS_ROOT) -> int:
    parser = argparse.ArgumentParser(
        prog="observe-register-account",
        description="Add a login account to the pool, or refresh one and bring it back to active.",
    )
    parser.add_argument("--label", required=True, help="the account's name, unique per platform")
    parser.add_argument("--credentials", required=True,
                        help="the credential file's path in this container: a cookie file under"
                             " /secrets/facebook/, or an egress file under /secrets/threads/ or"
                             " /secrets/facebook_anon/")
    parser.add_argument("--hourly-budget", required=True, type=_positive,
                        help="requests per hour all jobs together may make with this account")
    parser.add_argument("--fallback-budget", type=_positive,
                        help="a lower budget (typically the old one) the account drops to for an"
                             " hour after the platform warns or blocks it, instead of stopping")
    parser.add_argument("--platform", default="facebook_page", choices=sorted(CREDENTIAL_FOLDERS),
                        help="the account pool: facebook_page (cookies), threads (the egress"
                             " identity every Threads source shares) or facebook_anon (the egress"
                             " identity logged-out Facebook reads share) (default: %(default)s)")
    args = parser.parse_args(argv)

    from observe.db import MissingDsnError, connect

    account = f"{args.platform}/{args.label}"
    try:
        check_credential_file(args.platform, args.credentials, secrets_root=secrets_root)
        with connect("ingest", autocommit=True) as conn:
            account_id = accounts.register(
                conn, args.platform, args.label, args.credentials, args.hourly_budget,
                args.fallback_budget,
            )
    except (ValueError, CredentialFileError, MissingDsnError, psycopg.Error, OSError) as exc:
        print(f"observe-register-account: {account}: {exc}", file=sys.stderr)
        return 1
    print(
        f"observe-register-account: {account} (id {account_id}) is active:"
        f" credential_ref={args.credentials} hourly_budget={args.hourly_budget}"
        + (f" fallback_hourly_budget={args.fallback_budget}" if args.fallback_budget else "")
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
