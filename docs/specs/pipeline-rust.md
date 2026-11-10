# Spec: Pipeline implementation in Rust

Status: ready for implementation · 2026-11-10
Terms: see `GLOSSARY.md`. Implements the behaviour in `docs/specs/pipeline.md` (what the
pipeline does) in Rust; this document decides how it's built, run and tested. Container
rules: `docs/specs/containers.md`. Delivery order: stage 2 of
`docs/specs/implementation-plan.md`.

## Problem Statement

The pipeline is the long-running, always-on part of the system:
- It claims and moves every inbox item through eight stages.
- It folds and matches Vietnamese text.
- It interprets rules, including rules an LLM wrote.
- It computes similarity and heat.
- It calls the Claude API and Google Places.

It must run for weeks unattended on one modest host, never stop on one bad item, and
never let a wrong or hostile input (a post, an LLM answer, an LLM-written rule) do
more than produce a wrong decision that the checks catch.

Ingestion is written in Python because its scrapers are Python libraries. Nothing in
the pipeline needs those libraries. The operator wants the pipeline in Rust:
- type-checked code for the decision engine's many states and outputs
- predictable memory and CPU for always-on workers
- a single static binary per container
- a regex engine that can't be made to backtrack forever by an LLM-written rule

## Solution

The pipeline is one Rust program, `observe-pipeline`, built from a Cargo workspace in
the repository and shipped as one container image.
- **Workers:** the long-running `pipeline` service runs the stage workers.
- **Commands:** an on-demand `pipeline-ops` service runs the operator commands from the
  same image (review, rules, golden set, replay, metrics, LLM evaluation and usage).

**What it shares with the Python side, and nothing else:**
- **The database:** the `ingest` tables the `pipeline_writer` role may read or write.
- **Files:** `sources.yaml` (for source trust), the corpus and golden set files, and
  the migrations.

Migrations stay with dbmate, so the schema has one owner. Behaviour, seams and exit
criteria are those of `docs/specs/pipeline.md` and stage 2 of the implementation
plan, unchanged.

## User Stories

### Operator: running the pipeline

1. As an operator, I want the pipeline to run as a single binary in its own container, so that starting, stopping and updating it is one service.
2. As an operator, I want operator commands to run from the same image as the workers, so that a command never disagrees with the workers about schemas, rules or configuration.
3. As an operator, I want `make pipeline CMD="..."` (and the plain `docker compose` equivalent) to run any pipeline command, so that operating the pipeline works like operating ingestion.
4. As an operator, I want the workers to stop cleanly on a stop signal, finishing or releasing the item in hand, so that a deploy never leaves items half-processed.
5. As an operator, I want a worker crash to release its claimed items automatically, so that a restart picks them up without manual repair.
6. As an operator, I want structured JSON logs on stdout with the item, stage and error on every failure, so that I can follow one item through the logs.
7. As an operator, I want a health check that reports the database connection and the time since each stage last made progress, so that a stuck stage shows up in `docker compose ps`.
8. As an operator, I want configuration files (quality, LLM, seed rules) reloaded within a minute of an edit, so that tuning needs no restart.
9. As an operator, I want an invalid configuration file rejected with an error naming the field, while the last valid one stays in force (or, for the LLM, the LLM is switched off), so that a typo can't change behaviour silently.
10. As an operator, I want the pipeline to read each source's trust from `sources.yaml`, so that trust is set in one place for both sides.

### Operator: safety

11. As an operator, I want LLM-written rule regexes run by a linear-time regex engine with size limits, so that no rule can hang a worker.
12. As an operator, I want every LLM answer and rule parsed into typed structures and rejected when they don't fit, so that malformed data never reaches the database.
13. As an operator, I want the pipeline's database role limited to what the pipeline spec grants, so that a bug can't write to the inbox.
14. As an operator, I want the Claude API key and the Google credentials mounted only into the pipeline's containers, so that ingestion and the server never see them.
15. As an operator, I want third-party crates pinned in a lock file and checked for known vulnerabilities and licences, so that the dependency tree is as deliberate as the pinned Facebook library.
16. As an operator, I want no error ignored in the code (no silent unwraps, no discarded results), so that every failure is either handled, retried or recorded with its reason.

### Operator: external services

17. As an operator, I want the Claude API called through a small client that follows the API's documented request and error shapes, so that retries, rate limits, refusals and request ids behave as the API specifies.
18. As an operator, I want rate-limited and overloaded API calls retried with backoff that honours the server's retry-after, so that a busy API slows the pipeline instead of failing items.
19. As an operator, I want each API call's request id logged and stored, so that a problem can be reported to the provider.
20. As an operator, I want the Message Batches API usable for replays, so that re-processing history costs half.
21. As an operator, I want Places called with the service-account credentials, and its token refreshed automatically, so that place resolution needs no manual token handling.

### Developer

22. As a developer, I want `make test` to run the Rust tests next to the Python tests, against the same kind of throwaway Postgres + PostGIS, so that one command checks the whole system.
23. As a developer, I want each Rust database test to get its own fresh, migrated database, so that tests run in parallel and never see each other's rows.
24. As a developer, I want the Rust tests to read the same corpus manifest, fixtures and golden set as the Python tests, so that both sides are tested on the same real data.
25. As a developer, I want recorded real Claude API and Places responses replayed at the HTTP boundary, so that tests exercise our request building and response parsing without spending credit.
26. As a developer, I want a pinned Rust toolchain, formatting and lint checks in the test run, so that every machine builds the same binary.
27. As a developer, I want build caches kept in container volumes, so that rebuilding in containers stays fast without a host toolchain.
28. As a developer, I want the pipeline's modules testable without the database where they're pure (normalizer, gate, signatures, rule interpreter, similarity), so that the long case tables run fast.

## Implementation Decisions

### Program and modules

One Cargo workspace, one binary (`observe-pipeline`) with subcommands:

| Subcommand | Does |
|---|---|
| `work [--stage S]` | run stage workers |
| `replay` | reset items in a range to a stage's input state (`--batch` to send LLM work through Message Batches) |
| `review` | show the human review queue and record answers |
| `rules list / show / approve / reject / retire` | manage rules |
| `golden add / run` | maintain and run the golden set |
| `metrics` | per-task and per-source figures, LLM cost |
| `llm eval / usage / record` | golden set against the live API; usage report; record real responses as test fixtures |
| `health` | the container health check |

**Deep modules, each with a small interface** (names follow `docs/specs/pipeline.md`):
- **Pure, no I/O:**
  - `normalize`
  - `assess` (quality gate)
  - `fingerprint` / `similarity` (duplicates and story scoring)
  - `signature`
  - `rules` (the rule language: parse, validate, match, extract, render)
  - `heat`
  - `scrub`
- **Stores (Postgres), one per table group:**
  - item states and claiming
  - stage outputs
  - rules and examples
  - golden set
  - review queue
  - LLM calls
  - places and aliases
  - stories
  - metrics
  - each exposes typed operations, not SQL
- **Adapters, each behind a trait the stage code depends on:**
  - Claude Messages client
  - Places client
  - human review queue
  - recorded-response replayers for tests
- **Decision engine:**
  - `decide(task, input) → decision`
  - routing, the fallback chain, the learner, the validator
  - depends only on the rules module, the stores and the adapter traits
- **Stage runner:**
  - generic over a stage
  - claims, runs, writes the output and advances the state in one transaction
  - retries, dead letter, replay

### Runtime and libraries (chosen at the start of slice 2.1; any change is recorded)

- **Async runtime:** tokio. Each stage is a set of worker tasks in one process. Claims
  use `FOR UPDATE SKIP LOCKED` inside the stage transaction, so a crash rolls back and
  releases them.
- **Postgres:** sqlx with runtime-checked queries (no database needed at build time),
  covered by the store tests. PostGIS values cross the boundary as plain coordinates
  and GeoJSON text through SQL functions; no geometry types in Rust.
- **HTTP:** reqwest with rustls (no OpenSSL in the image).
- **Configuration:** YAML through serde, with unknown fields rejected, plus explicit
  validation after parsing. Files are re-read when their content hash changes,
  checked every minute (bind mounts and editors that replace files by rename both
  work).
- **Text:** Unicode normalization (NFD) for folding, with `đ`/`Đ` handled explicitly.
  The Rust `regex` crate is used everywhere, including the rule language: linear time,
  no backreferences or look-around, with compiled-size limits. The rule language's
  schema documents that syntax, so the LLM writes rules for it.
- **CLI:** clap. **Logging:** tracing with JSON output.
- **Errors:**
  - typed errors per module (thiserror), with context added at the binary's edges
    (anyhow)
  - lints deny `unwrap`/`expect` and silently discarded results outside tests; a
    justified exception carries a comment saying why it can't fail
  - this follows the repository owner's rule that no error is swallowed

### Claude API client

There is no official Anthropic SDK for Rust, so the pipeline talks to the Claude API
over HTTP directly, following the API's documented request and response shapes (the
LLM adapter section of `docs/specs/pipeline.md` says what is sent):
- **Messages:** model, system prompt blocks with `cache_control`, messages, `max_tokens`,
  `output_config` (effort and the structured output format), and the refusal fallback
  beta header and parameter when `refusal_fallback` is on.
- **Responses:**
  - parse content blocks by type, ignoring thinking blocks
  - check `stop_reason` before reading the content (`refusal`, `max_tokens`)
  - read `usage` for the token counts, including cache reads and writes
  - keep the `request-id` header
- **Errors:**
  - 400 / 401 / 403 / 404 are not retried
  - 408 / 409 / 429 / 5xx / 529 and connection errors are retried with exponential
    backoff and jitter, honouring `retry-after`, up to the `request` settings in
    `llm.yaml`
  - 401 / 403 stop the adapter with the `llm_unavailable` alert
- **Message Batches:** create, poll, read results keyed by `custom_id` (results come in
  any order).
- The API version header and beta header names are constants in one place, checked
  against the live API documentation when the client is written and whenever a feature
  is added.

### Places client

- **API:** the Places API (New) Text Search, restricted to the HCMC bounding box.
- **Credentials:** OAuth access tokens from the mounted service-account key, refreshed
  before expiry. The crate that does this is chosen and audited in slice 2.8; our own
  JWT exchange is the fallback.
- **Matching:** the prototype's name-matching rules (git history `d2c4ae5`,
  `observe/geocode.py`) are ported with their real-data test cases.

### Shared data with the Python side

- **Database:** only through the grants the pipeline spec gives `pipeline_writer`:
  - read the inbox
  - set `hot_until`
  - insert comment requests
  - everything else lives in the `pipeline` and `read` schemas
- **Migrations:** dbmate, as today. The Rust program never changes the schema, and
  refuses to start when the database's applied migration version is older than the
  one it was built against.
- **`sources.yaml`:** the pipeline reads each source's `id` and `trust` only, from the
  same mounted configuration directory. Other fields are the Python registry's
  business and are ignored. A source in the inbox with no entry gets trust `unknown`.
- **Corpus and golden set:** the Rust tests and `golden` commands read the same corpus
  manifest, committed fixtures, local corpus and golden-set files as the Python side.
  These file formats are now shared contracts: a change to one must update both readers.

### Containers

- **Images:**
  - **rust build:** a pinned Rust toolchain image with the dependency cache; builds the
    release binary.
  - **pipeline runtime:** the binary on a minimal, pinned base with CA certificates,
    non-root, read-only root filesystem.
  - **rust dev/test:** toolchain plus rustfmt, clippy and the dependency-audit tool;
    the cargo registry and target directory in named volumes.
- **Services:**
  - `pipeline`: runs `work`; long-running, on the `data` network, with internet egress
    to the Claude API and Google only.
  - `pipeline-ops`: on demand (tools profile), runs any other subcommand. Pipeline
    commands move out of the Python `ops` container's list.
- **Secrets:** the Claude API key and the Google service-account key are mounted only
  into `pipeline` and `pipeline-ops`. The Python `ops` container no longer gets the
  Google key.
- **Test stack:** `make test` runs the Python suite and the Rust suite (format check,
  lints, dependency audit, tests), each against the test stack's throwaway Postgres.
  `make test-rust` / `make test-python` run one side.

### Toolchain and dependencies

- The Rust toolchain version is pinned in the repository. `Cargo.lock` is committed.
- **New crates** are added deliberately: each addition says why in its commit. The
  dependency audit (advisories, licences, duplicate versions) fails the test run on a
  known vulnerability.
- No crate gets network access at build time beyond the registry, and no build script
  downloads anything.

## Testing Decisions

- **What a good test is:** unchanged from `docs/specs/pipeline.md`.
  - It feeds a module through its interface and checks what a caller can see:
    published views, stored states, rule states, decisions, recorded calls.
  - Expected values come from hand-checked real data, never from re-computing them the
    way the code does.
- **Seams** (the same four as the pipeline spec, now in Rust):
  1. **Pipeline (main seam):** inbox rows in; published views, item states and
     quarantine reasons out. It runs on a real Postgres + PostGIS, with the scripted
     fallback adapter and recorded Places responses.
  2. **Decision engine:** `decide` over a stream of items, with the scripted fallback,
     a fake rule writer and a fake clock.
  3. **Normalizer and quality gate tables:** labelled real sentences in, fields and
     verdicts out. These are pure, with no database.
  4. **LLM adapter at the HTTP boundary:**
     - recorded real Claude API request/response pairs, replayed by a local stand-in
       for the API
     - covers request building (byte-stable cached prefix, masking), parsing,
       validation, retries with `retry-after`, refusals, the spend cap and usage rows
     - the same replayer serves the Places recordings
- **Database tests:** each test gets its own database, created from a template that
  dbmate migrated once per run, so tests are isolated and run in parallel. The
  database is never mocked.
- **No test calls a live service.** `llm record` and `llm eval` are operator commands
  that spend credit.
- **Prior art:**
  - the Python suite's seams and fixture conventions (`tests/ingest/`, the corpus
    manifest, record/replay of real outputs)
  - the prototype's place-matching tests (git history `d2c4ae5`), ported with their
    real cases

## Out of Scope

- Rewriting ingestion in Rust. Ingestion stays Python because its scrapers are
  Python libraries.
- Sharing code between the Python and Rust sides; they share only the database and
  files listed above.
- An official Anthropic SDK for Rust, should one appear. Switching to it later is a
  change behind the Claude client's interface.
- The Go data-access server (stage 3) and the clients (stage 4).
- A Rust ML scorer.

## Further Notes

- **Cost of this choice:**
  - a second toolchain and image family in the repository
  - longer clean builds (kept down by cache volumes)
  - our own Claude API client in place of an official SDK. It's small, because the
    pipeline uses a narrow part of the API: Messages with structured output and
    caching, plus Batches.
- **Why the linear-time regex matters:** the learner turns LLM output into rules that
  run on every item. A backtracking engine would let one pathological pattern stall a
  worker. The Rust `regex` crate rules that out by design, and the size limit bounds
  memory.
- **Contracts to keep in sync across languages:**
  - the corpus manifest and golden-set file formats
  - `sources.yaml`'s `id` and `trust` fields
  - the grants on `ingest` tables
  - any change to these is made on both sides in the same commit.
