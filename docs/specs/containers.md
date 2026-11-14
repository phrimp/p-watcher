# Spec: Everything runs in containers

Status: implemented through C6 · 2026-11-06
Terms: see `GLOSSARY.md`. This spec applies to `docs/specs/system.md`,
`docs/specs/ingestion.md`, `docs/specs/pipeline.md` and
`docs/specs/implementation-plan.md`. Where they differ on how something runs, this
spec wins.

## Problem Statement

Before this work only Postgres and dbmate ran in containers. Everything else depended on the
machine it ran on:
- Python code and tests needed a virtualenv on the host, and every new dependency needed
  a manual `pip install`.
- Cron sync needed a `crontab` program, which this machine doesn't have.
- The test fixture called `docker run --network host` from the host.

So what we tested wasn't what we'd deploy, the 72-hour live run couldn't start, and a new
machine needed a hand-built setup.

## Solution

**Every process runs in a container: development, tests, one-off commands, scheduled
jobs and production.** The host only needs Docker and the repo checkout. It also holds
the secrets files and the configuration files that get mounted in.

**The one exception** is what can't be containerized: running the mobile app on a
device or emulator, and any iOS build, which needs macOS. Everything else in the
mobile toolchain runs in containers where it can.

## User Stories

### Developer

1. As a developer, I want Docker to be the only thing I install, so that a new machine works after a clone.
2. As a developer, I want one command to run the whole test suite in containers, so that tests behave the same on every machine.
3. As a developer, I want to run one test file in a container, so that the test-first loop stays fast.
4. As a developer, I want my code changes visible in the dev container without rebuilding, so that iterating is quick.
5. As a developer, I want new dependencies to arrive by rebuilding the image, so that nobody runs a manual install.
6. As a developer, I want locked dependency versions built into images, so that every build gets the same packages.
7. As a developer, I want tests to use their own throwaway database, so that test runs can't touch dev data.
8. As a developer, I want parallel test runs from separate worktrees not to collide, so that several workers can test at once.
9. As a developer, I want to run one source's job by hand with verbose output inside a container, so that I debug in the real environment.
10. As a developer, I want database access for debugging through a container, so that the database doesn't need to be exposed to the host.

### Operator

11. As an operator, I want one command to bring up the whole stack, so that starting the system is simple and repeatable.
12. As an operator, I want migrations to run as a one-shot container before anything that needs them starts, so that no part runs against an old schema.
13. As an operator, I want cron to run in a container, so that scheduling doesn't depend on the host's cron.
14. As an operator, I want editing `sources.yaml` on the host to reach the cron container within a minute, with a new source's first run at its next tick after that (about 2 minutes after the edit for a source polled every minute), so that reload works without a rebuild or restart.
15. As an operator, I want an invalid `sources.yaml` to leave the running schedule untouched, so that a typo doesn't stop polling.
16. As an operator, I want the cron container to start even if `sources.yaml` is invalid at startup, so that fixing the file recovers it without a restart.
17. As an operator, I want containers to restart on their own after a crash or a host reboot, and jobs to resume from their stored state, so that the 72-hour run survives interruptions.
18. As an operator, I want one job crashing, hanging or running out of memory not to take down the cron container, so that sources stay isolated.
19. As an operator, I want `status`, `replay`, account registration and review to run through one ops container, so that operating the system needs no host tools.
20. As an operator, I want replay in the ops container to respect the same per-source lock as cron jobs, so that the two can't race.
21. As an operator, I want all logs available through `docker compose logs`, with rotation limits, so that logs are in one place and can't fill the disk.
22. As an operator, I want health checks on long-running containers, so that I can see at a glance what's up.
23. As an operator, I want the database not published to the host in production, so that only containers on its network can reach it.
24. As an operator, I want nightly database backups from a container into a dedicated volume, so that backups don't depend on host cron.

### Security and data

25. As the data owner, I want containers to run as non-root users, so that a compromised scraper has less reach.
26. As the data owner, I want secrets mounted read-only and only into the containers that need them, so that the server and pipeline never see Facebook cookies.
27. As the data owner, I want secrets and private corpus files kept out of images and out of git, so that pushing an image leaks nothing.
28. As the data owner, I want scrapers kept away from database credentials, so that a third-party tool can't reach our data through them.
29. As the data owner, I want the Go server container on a network without the scrapers' internet-facing jobs, so that a compromised job can't reach the public edge.

## Implementation Decisions

### Images

| Image | Contains | Used by |
|---|---|---|
| **python runtime** | Python, locked dependencies, the `observe` package, console scripts, non-root user | cron container, ops container |
| **pipeline runtime** (stage 2) | the Rust `observe-pipeline` binary on a minimal base, non-root | `pipeline`, `pipeline-ops` (`docs/specs/pipeline-rust.md`) |
| **rust dev** (stage 2) | pinned Rust toolchain, rustfmt, clippy, dependency audit; cargo caches in volumes | Rust tests and builds |
| **python dev** | runtime + pytest, git, the dbmate binary | test and dev containers |
| **Go server** (stage 3) | static binary on a minimal base | server container |
| **web client** (stage 4) | built static files served by a small web server | web container |

- **Python version:** pinned to the tested minor version.
- **Base and tool images:** pinned by version, as Postgres and dbmate already are.
- **Dependencies:** a lock file with exact versions, installed at image build. The
  pinned facebook-gql-scraper commit stays pinned, so `git` is needed at build time only
  in the runtime image.
  - The vendored Threads scraper's `curl_cffi` has a lock file of its own,
    `requirements-threads.lock` (from `requirements-threads.in`), checked by hash and
    installed from wheels only (`--require-hashes --only-binary :all:`). It can't share the
    main lock: pip's hash mode covers every requirement or none, and the git pin can't be
    hashed. Its bundled libcurl is a wheel, not a heavy tool, so it stays in this image.
    Its `certifi` (shared with the main lock, same version) is installed first by the main
    lock, so that one package is not hash-checked.
- **Excluded from build context:** secrets, `.env`, `corpus-local`, `data` and local
  virtualenvs.
- **A scraper that needs heavy or conflicting tools gets its own image** with the job
  runner included and its own cron container. Scrapling's browser for `web` sources
  (slice 1.7) is the likely first case. Cron sync then only generates lines for the
  platforms that container serves.

### Compose stacks

One base Compose file plus small overlays:

| Stack | Purpose | Notable settings |
|---|---|---|
| **base** | long-running services | no host ports; restart policies, health checks, log rotation, resource limits |
| **dev** | local use | repo bind-mounted into Python containers; database published on `127.0.0.1` only, optional |
| **test** | test runs | its own Postgres on tmpfs; no published ports; unique project name per run |

Services:

| Service | Runs | Lifetime |
|---|---|---|
| `postgres` | Postgres + PostGIS | long-running |
| `migrate` | dbmate up | one-shot; the others wait for it to succeed |
| `db-init` | creates login users; passwords from secrets, dev defaults only in the dev stack | one-shot |
| `ingest-cron` | scheduler + cron sync + jobs | long-running |
| `ops` | status, replay, register account, review, any manual job; waits for `db-init` | on demand (`compose run`) |
| `backup` | nightly database dump to the backup volume | long-running |
| `pipeline` (stage 2) | Rust stage workers (`observe-pipeline work`) | long-running |
| `pipeline-ops` (stage 2) | pipeline operator commands from the same image (`make pipeline CMD=...`) | on demand (`compose run`) |
| `server` (stage 3) | Go data-access server | long-running |
| `proxy` (production) | nginx: reverse proxy with TLS (decided 2026-11-13; set up when moving to production, not before stage 4) | long-running |
| `web` (stage 4) | website | long-running |

**Commands:** a thin `Makefile` wraps Compose (`make up`, `make test`, `make ops
CMD=...`), and every target also works as a plain `docker compose` command.

**Networks:**
- `data`: `postgres` and everything that talks to it
- `edge`: `proxy`, `web`, `server`

Only `proxy` publishes ports in production. `ingest-cron` needs internet access for
scraping and has no route to `edge`.

**Volumes:**
- `pgdata`
- `backups`
- `cron-state`: the generated crontab
- `job-locks`: per-source lock files, shared by `ingest-cron` and `ops`
- `scraper-state`: library state such as Facebook doc ids and tokens

### Cron container

- **Scheduler: supercronic**, instead of system cron. It's built for containers: it runs
  as non-root, keeps the container's environment, and logs to stdout. System cron needs
  root, clears the environment and logs to syslog. Pinned to v0.2.51; the Dockerfile
  checks the binary's sha256 at build.
- **Reload, confirmed from supercronic v0.2.51's source and in the smoke test:** two
  triggers lead to the same reload, `SIGUSR2` and the `-inotify` flag. We use `-inotify`,
  so cron sync needs no process id: replacing the crontab by rename removes the watched
  file, and supercronic re-adds the watch and reloads. What a reload does:
  - It stops scheduling, **waits for every running job to finish**, then reads the file. A
    Facebook job at its 5-minute timeout can delay a reload, and all ticks until then, by
    that long. Reloads only follow an edit of `sources.yaml`, so this is accepted.
  - A crontab it can't parse is fatal, and the container restarts. Cron sync only ever
    writes lines it generated, and no one else writes the file.
  - As PID 1 it forks: the parent forwards signals and reaps orphans, so a job's stray
    children don't pile up as zombies. It waits for running jobs on `SIGTERM` too, hence
    the container's `stop_grace_period`.
- **The crontab is a file on the `cron-state` volume.** Cron sync's pure text core stays.
  Its command-line part stops calling `crontab -l` / `crontab -` and instead reads and
  atomically replaces that file, which triggers the scheduler's reload.
- **Jobs read the accepted copy.** Next to the crontab, cron sync keeps
  `sources.active.yaml`, the last `sources.yaml` it accepted, and job lines pass it as
  `--sources`. Jobs read their config on every run, so with the mounted file an invalid
  edit would keep the schedule but fail every job. The accepted copy is what makes an
  invalid edit harmless, and on the volume it also survives a restart. `ops` mounts the
  volume read-only and its commands read the same copy (`OBSERVE_SOURCES_FILE`; the live
  file until a first cron sync has made one). `status` says on its first line when the
  live file differs from the copy or doesn't load.
- **Health check:** every cron sync touches a `heartbeat` file on the volume, valid YAML or
  not. A fresh heartbeat shows the scheduler is really ticking.
- **New named volumes belong to root.** The one-shot `volume-init` service, with only
  `CAP_CHOWN`, hands them to the user the containers run as.
- **Startup:** run cron sync once, then start the scheduler. With an invalid
  `sources.yaml` and no earlier crontab, install a crontab holding just the every-minute
  cron sync line, so fixing the file recovers the schedule.
- **Isolation within one container:** each job is its own process with its own lock,
  timeout and process group, as already built. Crashes and hangs stay per job. A memory
  limit on the container and per-job timeouts bound the damage.
- **Per-job containers were considered and rejected for now:** the scheduler would need
  the Docker socket, which is effectively root on the host, and starting a container
  for every tick is heavy.
- **Times:** containers run in UTC. Ticks are interval-based and stored times are UTC,
  so nothing depends on local time.

### Backups

- **The `backup` service** runs `db/backup.sh` in the Postgres image, so `pg_dump` always
  matches the server. It dumps `observe` at 19:00 UTC (02:00 in Ho Chi Minh City,
  `OBSERVE_BACKUP_TIME_UTC`), and at start when the newest dump is over a day old, into the
  `backups` volume.
- **A dump is checked with `pg_restore --list`, then renamed into place.** A failed one is
  logged and retried hourly. Dumps older than 14 days go only after a good dump, so backups
  that keep failing never remove the last good ones. The health check turns unhealthy when
  the newest dump is over 26 hours old.
- **Roles go with each dump:** `pg_dumpall --globals-only --no-role-passwords` writes
  `observe-<time>.globals.sql` next to `observe-<time>.dump`, kept and removed with it.
- **Restore** (`make restore DUMP=file [DB=name]`) refuses a database that isn't empty. It
  replays the dump's saved roles first, creating those the server lacks; `db-init` then
  sets the login users' passwords.
- **Checked by `make ops-check`:** it restores into an empty database and onto a brand-new
  server, and compares every table's row count and a hash of the inbox.
- **The volume is on the same host as the database.** Copying dumps off the host is not
  built yet: it depends on the hosting provider.

### Configuration and secrets

- **Configuration directory:** `sources.yaml` moves into a `config` directory, later
  joined by the pipeline's quality config and seed rules. The **directory** is mounted
  read-only, not the single file: editors replace files by rename, and a single-file
  bind mount keeps showing the old copy.
- **Environment:** set by Compose, per service. The job runner, `status`, `replay` and
  `retention` no longer read a `.env` next to `sources.yaml`. Each service gets only the
  database URL for its own role, with no password in it: `DATABASE_<PART>_PASSWORD_FILE`
  names its mounted secret file.
- **Secrets:** a host folder mounted read-only at a fixed container path, separately per
  service:
  - Facebook cookies: `ingest-cron` and `ops` only
  - Threads egress identity (`secrets/threads/`, `{"egress": "direct"}`; a proxy's address and password later): `ingest-cron` and `ops` only
  - Google service account: `pipeline` and `pipeline-ops` only
  - Claude API key (Console): `ANTHROPIC_API_KEY` in the repo's `.env`, passed by Compose to `pipeline` and `pipeline-ops` only (decided 2026-11-11)
  - Google service account for Places: the key file `.env`'s `GOOGLE_SERVICE_ACCOUNT_FILE` names on the host, mounted as the `google_service_account` secret into `pipeline` and `pipeline-ops` only (slice 2.8); unset, an empty file is mounted and Places is off (or uses `GOOGLE_MAPS_API_KEY` from `.env`)
- **`credential_ref`** stores the container path, which keeps the absolute-path rule.
- **Writable scraper state moves out of the secrets folder.** The Facebook library's state
  file currently sits next to the cookies, which a read-only mount would break. It moves
  to the `scraper-state` volume.
- **File permissions:** secrets on the host may be mode `600`, so the dev stack runs
  containers as the host user's UID and GID. Production sets ownership explicitly.
- **Hardening:** non-root users everywhere, a read-only root filesystem with tmpfs for
  temporary files where the tools allow it, and all Linux capabilities dropped unless
  needed.

### Known limit on scraper isolation

The job runner already removes `DATABASE_*` from a scraper's environment. In one
container under one user, a determined scraper could still read its parent's
environment through `/proc`, or read the mounted database password file. Scrapers are pinned, reviewed code, and the ingest role
can only touch the `ingest` schema, so this is accepted for now. Running scrapers under a
separate user, or a job's scraper in its own container, is the upgrade if we adopt tools
we trust less.

### Tests

- **Everything runs in the test stack,** which uses the python dev image and its own
  tmpfs Postgres.
- **The test fixture runs the dbmate binary directly,** instead of `docker run --network
  host`, and uses the Compose service name as its default database address.
- **No Docker socket in test containers.**
- **Private corpus:** `corpus-local` is mounted read-only when present. Tests that need
  it keep skipping with a clear message when it's absent.
- **Worktrees:** each run gets a unique Compose project name. The worktree is the bind
  mount, so its code is what's tested. A worktree's `.git` file points outside the mount,
  so git-based checks must not depend on it: the corpus's ignore-rule test needs a form
  that also works there, or the main repo's git directory is mounted read-only.
- **Stage 3 and 4 tooling** (load tests, browser tests) also runs from containers.

### Mobile exception

Android builds run in a container. iOS builds and running on a device or emulator
happen outside containers. Mobile tests call the containerized server.

### Build order

These slices come before anything else in stage 1 continues:

| # | Slice | Done when |
|---|---|---|
| C1 | Images, lock file and build context exclusions | the runtime and dev images build from a clean checkout; no secrets or private data in image layers |
| C2 | Compose stacks: base, dev, test; `migrate`, `db-init`, networks, volumes | `make up` on an empty machine gets a migrated database with login users; the database isn't published in the base stack |
| C3 | Tests in containers: fixture change, test stack, worktree-safe runs | the whole suite passes through `make test` with no host Python, including from a worktree and with two runs at once |
| C4 | Cron container: supercronic, file-based cron sync, config directory, lock volume, scraper state volume, environment and secrets per service | stack smoke test passes (see Testing Decisions) |
| C5 | Ops container commands and `backup` | status, replay, account registration and manual jobs work through `ops`; a backup restores into an empty database |
| C6 | Remove host paths: the `.venv` instructions, host-based `.env` URLs, `make` targets using host Python | a fresh clone followed only by the README runs tests and the stack |

## Testing Decisions

- **A good test uses a module's interface and checks results a caller can see.** Running
  in containers doesn't change what gets tested, only where.
- **Existing seams stay,** and run unchanged in the test stack: ingest, job runner, cron
  sync's text core, and the stage-0 migrated-database tests.
- **One new seam, the stack smoke test (the highest available):**
  - Bring up a clean, uniquely named stack, with a small container serving a **recorded
    real RSS feed from the corpus** in place of the outlet.
  - The `ingest-cron` scheduler really ticks. The test observes only the outcome: inbox
    rows and a `fetch_runs` row with outcome `ok`.
  - Edit `sources.yaml` in the mounted config directory and see a new source polled every
    minute run about 2 minutes later: a minute for cron sync, then its next tick. Make it invalid, and see the running schedule survive.
  - Restart `ingest-cron`, and see the source continue from its stored state.
  - It takes a few minutes because of real ticks, so it's a separate `make` target, not
    part of every test run.
- **Prior art:** the 198 existing tests. The stack smoke test is new; its style follows
  the existing tests, with real recorded input and outcomes asserted from the database.

## Out of Scope

- Kubernetes or any orchestrator beyond Compose.
- A hosted image registry and CI builds. Images build locally for now.
- Choosing the hosting provider.
- Scaling beyond one host.
- Per-job containers and separate scraper users (see the known limit above).

## Further Notes

- **What changes in existing code:** the cron sync command-line part, the test fixture,
  the Facebook scraper's state path, the job runner's `.env` reading, the corpus
  ignore-rule test and the dev-user script. Business logic, parsers and the schema are
  unaffected.
- **Dev data:** the existing `pgdata` volume keeps working. It holds only 110 test items
  and can be recreated.
- **Why this comes first:** the 72-hour live run must test what we'd deploy, and this
  also retires the manual `pip install` step.
- **Prototype:** v0.2's `observe` command, its modules and its map page were removed in C6,
  as the implementation plan said. The lessons live in the corpus and specs, and the code
  stays in git history (`git show d2c4ae5:observe/geocode.py`). Stage 2 reuses that geocoding
  logic.
