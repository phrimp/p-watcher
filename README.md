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
  extension and saved in `secrets/`. Don't log out of that account in the browser: logging
  out invalidates the cookies.

`secrets/`, `.env`, `data/` and `corpus-local/` are git-ignored and never go into images.

## Commands

| Command | Does |
|---|---|
| `make up` | build images, start the stack, migrate the database |
| `make test` | run the whole test suite in the test stack |
| `make test T=tests/ingest/test_job_runner.py` | run one test file |
| `make smoke` | the stack smoke test (a few minutes, real scheduler ticks) |
| `make ops CMD="observe-status"` | run an operator command in the ops container |
| `docker compose logs -f ingest-cron` | follow the jobs' logs |
| `make down` | stop the stack |

Sources are listed in `config/sources.yaml`. Editing that file takes effect within about a
minute, with no restart.
