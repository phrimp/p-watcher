# observe

Collects useful, current information about Ho Chi Minh City from public sources, and
will serve it to a website and a mobile app. See `docs/specs/system.md`.

**Status:** stage 1 (ingestion). Everything runs in containers: nothing is installed on the
host apart from Docker, Compose and `make`.

## Documents

| Document | Covers |
|---|---|
| `docs/specs/system.md` | how the parts fit together; the Go data-access server |
| `docs/specs/containers.md` | how everything runs in containers |
| `docs/specs/ingestion.md` | sources → inbox |
| `docs/specs/pipeline.md` | inbox → read model |
| `docs/specs/pipeline-rust.md` | how the pipeline is built in Rust (`pipeline/`) |
| `docs/specs/implementation-plan.md` | build order and exit criteria |
| `GLOSSARY.md` | the project's terms |

## Setup

You need Docker with Compose, `make`, and this repo. Then:

```sh
mkdir -p secrets/facebook secrets/threads   # needed by `make cron` and `make ops`, even if empty
make test                   # the whole suite, in a throwaway stack
make up                     # the dev stack: database, migrations, login users, backups
make ops CMD=observe-status
```

Tests and the dev stack need nothing else. To go further, provide:

- **Facebook:** cookies of a **throwaway** account, exported as JSON with the Cookie-Editor
  extension and saved in `secrets/facebook/`, which is mounted read-only at
  `/secrets/facebook`. Don't log out of that account in the browser: logging out invalidates
  the cookies. Then register the account, as in the table below. Facebook sources' jobs end
  as "skipped (no account)" until one is registered.
- **Production database passwords:** `make up` uses the dev passwords in `db/dev-secrets/`.
  The base stack (`make up STACK=base`) instead reads `postgres_password` (URL-safe),
  `observe_ingest_password`, `observe_pipeline_password` and `observe_server_password` from
  `secrets/db/`, or from `OBSERVE_DB_SECRETS_DIR`.

`secrets/`, `.env` and `corpus-local/` are git-ignored and never go into images. Compose
sets each service's environment, so no part reads a `.env` for settings or database URLs.

## Commands

| Command | Does |
|---|---|
| `make up` | build images, start the database, migrate it (`STACK=base` also starts the scheduler and the pipeline) |
| `make cron` | start the scheduler in the dev stack: it polls the real sources in `config/sources.yaml` |
| `make psql` | a superuser `psql` on the `observe` database, in the container |
| `make test` | run every test (Python and Rust) in throwaway test stacks |
| `make test-python T=tests/ingest/test_job_runner.py` | the Python tests, or one file |
| `make test-rust`, `make test-rust R="--test schema"` | the Rust pipeline's format check, lints, dependency audit and tests (`R`: cargo test arguments) |
| `make rust-fmt`, `make rust-lock` | format the Rust sources; regenerate `pipeline/Cargo.lock` (both in a container) |
| `make pipeline-up` | start the pipeline's stage workers in the dev stack |
| `make pipeline CMD="replay --stage understand --source ID --since 2026-11-09T00:00:00Z --reason why"` | a pipeline operator command (`CMD=--help` lists them) |
| `make test CORPUS_LOCAL=/path/to/corpus-local` | test with a private corpus from elsewhere, such as from a worktree; without one its tests skip |
| `make lock` | regenerate the lock files after changing dependencies in `pyproject.toml` or `requirements-threads.in` (the Threads lock carries hashes) |
| `make smoke` | the stack smoke test (about 10 minutes, real scheduler ticks, recorded feeds on an internal network) |
| `make ops CMD="observe-status"` | source, account and queue health |
| `make ops CMD="observe-job -v --force rss.vnexpress.thoi-su"` | run one source's job now, with its details |
| `make ops CMD="observe-replay --source ID --since 2026-11-01"` | re-parse stored payloads; refused while that source's job runs |
| `make ops CMD="observe-register-account --label NAME --credentials /secrets/facebook/NAME.json --hourly-budget 40"` | add an account from a cookie file in `secrets/facebook/`; run it again after replacing expired cookies to revive a dead account |
| `make ops CMD="observe-register-account --platform threads --label egress-default --credentials /secrets/threads/egress-default.json --hourly-budget 60 --fallback-budget 30"` | the Threads egress identity, needed before any Threads source runs: `secrets/threads/egress-default.json` holds `{"egress": "direct"}`; every Threads source shares its hourly budget, and a block pauses them all |
| `make ops-check` | check the ops commands and a backup restore in a throwaway stack (about 3 minutes, recorded feeds) |
| `make backup-list`, `make backup-now` | list the dumps in the `backups` volume; take one now |
| `make restore DUMP=observe-20261106T190000Z.dump [DB=name]` | restore a dump into an empty or missing database |
| `docker compose logs -f ingest-cron` | follow the jobs' logs (`pipeline` for the pipeline's) |
| `make down` | stop the stack; volumes are kept |

Under `make up` the dev database is on `127.0.0.1:54329`. `OBSERVE_DB_PORT` picks another
port, and setting it empty picks a free one. `COMPOSE_PROJECT_NAME` runs a separate stack with
its own volumes.

`make up` also starts the `backup` service: a dump every night at 02:00 Ho Chi Minh time in
the `backups` volume, kept for 14 days. To recover on a machine with an empty database volume,
run `make restore DUMP=...` first: `make up` would migrate the database, and a restore refuses
one that isn't empty. The volume must be copied off the host by hand for now.

Every `make` target wraps `docker compose`, so you can run the same commands directly.

Sources are listed in `config/sources.yaml`. Cron sync picks up an edit within a minute, with
no restart. A new source's first run then comes at its next tick: about 2 minutes after the
edit for a source polled every minute, and up to its interval later for a slower one, since
a 20-minute source ticks at :00, :20 and :40. An invalid edit is logged and changes nothing
until it's fixed.
