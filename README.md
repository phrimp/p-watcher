# observe

Collects useful, current information about Ho Chi Minh City from public sources, and
will serve it to a website and a mobile app. See `docs/specs/system.md`.

**Status:** stage 1 (ingestion) is being moved into containers. The commands below are
the target and take effect as slices C1–C6 of `docs/specs/containers.md` land. Nothing is
installed on the host apart from Docker.

## Documents

| Document | Covers |
|---|---|
| `docs/specs/system.md` | how the parts fit together; the Go data-access server |
| `docs/specs/containers.md` | how everything runs in containers |
| `docs/specs/ingestion.md` | sources → inbox |
| `docs/specs/pipeline.md` | inbox → read model |
| `docs/specs/implementation-plan.md` | build order and exit criteria |
| `GLOSSARY.md` | the project's terms |

## Setup

You need Docker with Compose, and this repo. Then provide:

- **Google:** a service account key in `secrets/`, with the Places API (New) enabled on
  its project.
- **Facebook:** cookies of a **throwaway** account, exported as JSON with the Cookie-Editor
  extension and saved in `secrets/facebook/`. Don't log out of that account in the browser:
  logging out invalidates the cookies. The folder must exist for `ingest-cron` to start,
  even if empty; it's mounted read-only at `/secrets/facebook`.

- **Production database passwords:** `make up` uses the dev passwords in `db/dev-secrets/`.
  The base stack (`make up STACK=base`) instead reads `postgres_password` (URL-safe),
  `observe_ingest_password`, `observe_pipeline_password` and `observe_server_password` from
  `secrets/db/`, or from `OBSERVE_DB_SECRETS_DIR`.

`secrets/`, `.env`, `data/` and `corpus-local/` are git-ignored and never go into images.

## Commands

| Command | Does |
|---|---|
| `make up` | build images, start the database, migrate it (`STACK=base` also starts the scheduler) |
| `make cron` | start the scheduler in the dev stack: it polls the real sources in `config/sources.yaml` |
| `make test` | run the whole test suite in the test stack |
| `make test T=tests/ingest/test_job_runner.py` | run one test file |
| `make test CORPUS_LOCAL=/path/to/corpus-local` | test with a private corpus from elsewhere, such as from a worktree; without one its tests skip |
| `make lock` | regenerate the lock files after changing dependencies in `pyproject.toml` |
| `make smoke` | the stack smoke test (about 10 minutes, real scheduler ticks, recorded feeds on an internal network) |
| `make ops CMD="observe-status"` | source, account and queue health |
| `make ops CMD="observe-job -v --force rss.vnexpress.thoi-su"` | run one source's job now, with its details |
| `make ops CMD="observe-replay --source ID --since 2026-11-01"` | re-parse stored payloads; refused while that source's job runs |
| `make ops CMD="observe-register-account --label NAME --credentials /secrets/facebook/NAME.json --hourly-budget 40"` | add an account from a cookie file in `secrets/facebook/`; run it again after replacing expired cookies to revive a dead account |
| `make ops-check` | check the ops commands and a backup restore in a throwaway stack (about 3 minutes, recorded feeds) |
| `make backup-list`, `make backup-now` | list the dumps in the `backups` volume; take one now |
| `make restore DUMP=observe-20261106T190000Z.dump [DB=name]` | restore a dump into an empty or missing database |
| `docker compose logs -f ingest-cron` | follow the jobs' logs |
| `make down` | stop the stack; volumes are kept |

Under `make up` the dev database is on `127.0.0.1:54329`. `OBSERVE_DB_PORT` picks another
port, and setting it empty picks a free one. `COMPOSE_PROJECT_NAME` runs a separate stack with
its own volumes.

`make up` also starts the `backup` service: a dump every night at 02:00 Ho Chi Minh time in
the `backups` volume, kept for 14 days. To recover on a machine with an empty database volume,
run `make restore DUMP=...` first: `make up` would migrate the database, and a restore refuses
one that isn't empty. The volume must be copied off the host by hand for now.

Sources are listed in `config/sources.yaml`. Editing that file takes effect within about a
minute, with no restart. An invalid edit is logged and changes nothing until it's fixed.
