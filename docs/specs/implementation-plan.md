# Spec: Implementation plan (crons → pipeline → read data server → client)

Status: ready for implementation · 2026-11-06 · stage 2 replanned with the Claude API LLM adapter 2026-11-10 · pipeline in Rust (`docs/specs/pipeline-rust.md`)
Terms: see `GLOSSARY.md`. Implements:
- `docs/specs/system.md`
- `docs/specs/ingestion.md`
- `docs/specs/pipeline.md`
- `docs/specs/containers.md`: everything below runs in containers

## Problem Statement

The system is specified in three documents, but nothing tells us in which order to
build it, when a stage is finished, or how to know it works on the city's real,
messy data.

The prototypes showed that synthetic tests miss what actually breaks:
- every RSS feed had its own date or encoding quirk
- Facebook search was 90% ads
- Places returned a shop named after a street instead of the street
- a Facebook session died after a day

A plan that tests only with made-up inputs would pass its tests and fail in the city.

## Solution

Ship in four stages, each usable and proven before the next starts:

1. **Crons (ingestion):** real sources fill the inbox reliably.
2. **Pipeline:** inbox items become trustworthy stories in the read model.
3. **Read data server (Go):** clients can query the read model.
4. **Client side:** a website map first, then the mobile app.

**Each stage is built in thin vertical slices.** Each slice is tested at its agreed
seam with **real data**: recorded real source output, recorded real Places responses,
and labelled items taken from real posts. Each stage ends with a **live acceptance
run** against real sources and measured **exit criteria**. A stage's real output
becomes the next stage's test data, so the corpus grows with the system.

## User Stories

### Team (planning and delivery)

1. As the team, I want the work split into four ordered stages, so that each stage builds on a proven one.
2. As the team, I want each stage split into small slices that each end in working, tested behaviour, so that progress is visible and reviewable.
3. As the team, I want explicit exit criteria for every stage, so that "done" is measured, not argued.
4. As the team, I want a live acceptance run against real sources at the end of each stage, so that we learn about real-world failures before building on top.
5. As the team, I want the decisions that block each stage listed up front, so that nobody waits on a decision at the last moment.
6. As the team, I want each stage's real output kept as the next stage's test data, so that tests always reflect the real city.

### Developer (testing with real data)

7. As a developer, I want a real-data corpus of recorded scraper outputs per platform and source, so that parser and adapter tests run on what sources actually return.
8. As a developer, I want the corpus to include every quirk we've seen (Tuổi Trẻ US-style dates, SGGP's missing timezone, Thanh Niên's HTML entities, NLĐ's empty response, Facebook page timelines, ad-heavy Facebook results), so that known failures stay fixed.
9. As a developer, I want a record mode for scrapers that saves a real run's raw output into the corpus, so that adding a fixture is one command.
10. As a developer, I want a record/replay adapter for the Places API, so that place-resolver tests use real Places answers without paying for calls on every test run.
11. As a developer, I want a golden set of labelled items made from real posts and my reviews, so that understanding and resolution are measured against reality.
12. As a developer, I want a throwaway containerized Postgres + PostGIS with all migrations applied for every test run, so that database behaviour is real, not mocked.
13. As a developer, I want a snapshot of the real read schema from the pipeline's acceptance run, so that server and client tests use real stories and places.
14. As a developer, I want one command that runs a stage's tests, so that checking a slice is quick.
15. As a developer, I want fixtures containing private people's content kept out of the repo, so that personal data isn't committed.

### Operator (acceptance)

16. As an operator, I want stage 1 to run against at least 10 real sources for 72 hours before the pipeline starts, so that scheduling, locks, accounts and quirks are proven.
17. As an operator, I want stage 2 to run on the live inbox for 7 days before the server ships, so that accuracy, privacy and freshness are measured on real flow.
18. As an operator, I want stage 3 tested under realistic query load before clients depend on it, so that latency is known.
19. As an operator, I want the website tested by real people in real places (the map around them) before the mobile app starts, so that the product question is answered early.

## Implementation Decisions

### Stage 0 (inside stage 1, first): foundations

- **Choose and set up the migration tool.** Create the `ingest`, `pipeline` and
  `read` schemas and the three database roles (system spec).
- **Containers for everything** (`docs/specs/containers.md`, slices C1–C6): Python
  images, Compose stacks, tests in containers, the cron container, the ops container.
  The host needs only Docker. These come before the remaining stage-1 work and the
  72-hour run.
- **Real-data corpus:**
  - **Contents:** recorded scraper outputs, recorded Places responses, the golden set
    and read-model snapshots. Each fixture records its source, capture time and the
    known quirk it covers.
  - **Storage:** fixtures from **public outlets and pages** (news RSS, outlet and
    government pages) may be committed, trimmed to what the tests need. Fixtures from
    **groups and comments**, which may contain private people's content, live in a
    git-ignored local corpus. Tests that need them skip with a clear message when
    it's absent.
- **Seed the corpus** from what we already have:
  - the five RSS feeds captured on 2026-11-04, plus re-captures as needed
  - the five Facebook page timelines (75 posts) from the 2026-11-03/04 probe
  - the Places candidates recorded during geocoder testing
  - my reviews of the 14 posts and 146 items, as the first golden items
- **Retire the v0.2 prototype** once stage 1 replaces collection. Its tests and
  lessons carry over into the corpus and the specs. Done in container slice C6. The code
  stays in git history at `d2c4ae5`; stage 2 reuses its geocoding logic
  (`git show d2c4ae5:observe/geocode.py`).

### Stage 1: Crons (ingestion)

**Slices:**

| # | Slice | Done when |
|---|---|---|
| 1.1 | `ingest` schema migrations: inbox, ingest errors, source state, accounts, leases, fetch runs | migrations apply and roll forward on a clean database |
| 1.2 | Envelope schema v1 + `rss` platform (parser, adapter) + ingest runner | real recorded output of the 5 RSS feeds ingests correctly, every quirk handled; re-ingesting the same output creates no duplicates; changed text creates a new version |
| 1.3 | Job runner: due check, per-source lock, scraper timeout, exit-code mapping, source state, fetch runs | fake scraper scripts replaying real recorded outputs produce the right states and run records; overlapping ticks skip |
| 1.4 | Cron sync from `sources.yaml` (managed crontab block in the cron container, reload by hash) | the real `sources.yaml` with the tested pages and feeds generates the expected block; invalid YAML keeps the old block |
| 1.5 | `facebook_page` platform + account pool (lease, budget, health) | recorded real page timelines ingest; leases never double-assign under parallel jobs; an expired-session exit marks the account dead |
| 1.6 | Replay, payload retention, `status`, alerts | replay of a recorded source after a parser change versions only changed items; status shows the live soak state |
| 1.7 | `facebook_group` and `web` (Scrapling, VOV Giao thông) platforms | recorded real group and web outputs ingest (local corpus for groups) |

**Exit criteria (72 h live run in the Compose stack, ≥ 10 real sources: RSS feeds, outlet and page sources, at least 1 group if accounts allow):**
- ≥ 99% of due runs executed, and no overlapping runs for any source
- every failure has a recorded reason; no unhandled exceptions
- invalid items < 1% of items seen, each with a reason
- Facebook usage stays within each account's budget, and no account dies without being detected
- a manual spot check of 50 random inbox items against their sources finds no wrong text, time or URL

**Blocking decisions:**
- the migration tool (before 1.1)
- Facebook accounts and re-exported cookies (before 1.5)
- which groups to follow and whether the accounts can join them (before 1.7)

### Stage 2: Pipeline

**Goal:** inbox items become trustworthy, scrubbed stories in the read model, with
Claude (Claude API) as the decision engine's fallback, human review behind it, and
rules taking over recurring formats.

**Order:** the first four slices build a **walking skeleton**: items flow from the
inbox to a published view as early as possible (stub stages first, then the real
ones), so every later slice is tested on the live soak data end to end. The LLM
adapter comes right after the decision engine core, so understanding works on real
items before place resolution and stories are built on top of it.

**Slices:**

| # | Slice | Done when |
|---|---|---|
| 2.1 | Rust workspace, pinned toolchain, pipeline images, `pipeline` and `pipeline-ops` services, Rust tests in `make test` (fresh database per test); `pipeline` schema; stage runner (states, claiming, retries, dead letter, replay, lineage); stub stages through to a stub publisher | stage-1 soak items flow from the inbox to a stub view; a failing item fails alone and ends `dead` after 3 attempts; replay resets a source and time range; a new inbox version is picked up exactly once |
| 2.2 | Normalizer (folding, abbreviations, teencode, old ↔ new administrative names, time flags, masking flags) | labelled real sentences from the corpus give the expected fields; the 2025 administrative-unit table loads from its source with a count check |
| 2.3 | Quality gate (reloadable configuration, verdicts, reason codes, per-source metrics) | the 2026-11-03 Facebook ads and other labelled real items get the expected verdicts; per-source figures computed from the soak |
| 2.4 | Duplicate detector | real syndicated stories across outlets (e.g. the same Bộ Công an press briefing in Tuổi Trẻ, Thanh Niên and SGGP) are linked to one canonical item; copies never reach understanding |
| 2.5 | Decision engine core: routing, rule store, signatures, example store, fallback chain ending in the **human review queue**, `pipeline review` | real soak items without rules go to review; answers are stored as examples; hand-written seed templates handle their formats and skip the fallback (built 2026-11-11 for the formats our sources really carry, the government page's alerts; EVN outage notices and VOV traffic reports wait for those sources) |
| 2.6 | **LLM adapter (Claude API), `understand` task:** API key secret, the operator-written `llm.yaml` (schema-checked, reloadable, no values in code; an invalid file switches the LLM off with an alert), versioned prompt with cached prefix, masking, structured output and validation, confidence routing to review, refusals, spend cap and alert, `llm_calls` usage records, `pipeline llm usage`; recorder for real API responses | recorded real responses for soak items give the expected fields; a malformed, low-confidence or refused answer lands in review with its reason; the cap stops calls and raises the alert; the cached prefix is byte-identical across items; no test calls the live API |
| 2.7 | **`pipeline llm eval`** and the first live LLM check | an operator-run comparison of the `understand` prompt on the golden set with the live API reports accuracy, cost and latency, and the result is written up in the repo; prompt iterations are recorded as prompt versions (built 2026-11-11: `docs/evals/2026-11-11-baseline.md`; `understand/2` from `docs/understand-guide.md`; measured on unchecked labels, to measure again after the human check) |
| 2.8 | Place resolver: Places adapter + record/replay, aliases, negative aliases, candidates to `pick_candidate` (LLM prompt and recordings) | recorded real Places answers resolve the tested places (An Sương, An Phú, Thủ Thiêm square and bridge, Hàng Xanh, Võ Chí Công…); Thọ Quang → not in the city; a chosen candidate becomes an alias example and the next identical mention needs no call (built 2026-11-11; see the pipeline spec's "Built so far (slice 2.8)") |
| 2.9 | Story assembler: grouping, uncertain pairs to `same_story` (LLM prompt and recordings), lifecycle, corroboration with source trust | real multi-source stories (the ECCO closure, the An Phú posts) group correctly; official-source confirmation works; a remembered judgement answers the same pair without a call (built 2026-11-12 with the LLM's answers from a stand-in: recordings of real `same_story` answers still to capture; see the pipeline spec's "Built so far (slice 2.9)") |
| 2.10 | Signals: heat with split weights, hot areas, `hot_until` | replayed soak data produces the expected heat; `hot_until` reaches source state (built 2026-11-12; see the pipeline spec's "Built so far (slice 2.10)") |
| 2.11 | Read model publisher: versioned views, scrubbing (safe text only: summaries written without private names, outlet and official titles, pattern masking; decided 2026-11-12) | views match hand-checked expectations for a soak sample; phone numbers, plates and names from real ads and posts never appear (built 2026-11-12; see the pipeline spec's "Built so far (slice 2.11)") |
| 2.12 | Learning loop: learner with the LLM's `write_rule`, validator with the golden set, shadow, approval (`pipeline rules`), audit, demotion | on replayed real examples, rules are proposed by the LLM, validated, shadowed, approved and audited per the pipeline spec; a rule that drops below 90% precision is demoted (built 2026-11-12 for `understand` rules; see the pipeline spec's "Built so far (slice 2.12)") |
| 2.13 | Batch replays through the Message Batches API | a replay of a soak day's `understand` work runs as a batch, its results land as decisions with the same validation, and its cost is about half the live cost in `llm_calls` (built 2026-11-12 for `understand`, tested with the Batches API stand-in; see the pipeline spec's "Built so far (slice 2.13)") |

**Real data per slice:** the stage-1 soak inbox; the golden set (335 items, to be
human-checked before 2.7); recorded real Places responses; **recorded real Claude API
responses**, captured once by an operator command from soak items and committed when
the items are public (outlets and pages) or kept in the local corpus otherwise.

**Exit criteria (7-day run on the live inbox, LLM on, human review behind it):**
- **On the golden set:** category accuracy ≥ 90%; place resolution: wrong pins < 5%, and "not in the city" correct ≥ 95%
- **LLM:** answers sent to review (unsure, invalid, refused) < 15% of LLM calls; LLM spend within the daily cap every day, with cost per task and per day reported; no item `dead` because of a provider error
- **Scrubbing:** 0 personal-data leaks in an audit of 200 published stories
- **Freshness:** publication → read model measured and reported per tier (target ≤ 15 min, excluding review delay)
- **Rules:** coverage reported daily per task, with at least the seed templates and learned aliases active, and the share of LLM calls per item falling over the 7 days
- **Lineage:** every published story traces back to its inbox items, and every LLM decision to its model and prompt version

**Blocking decisions:**
- ~~the source of the 2025 administrative-unit changes (before 2.2)~~ decided 2026-11-11: the National Statistics Office's conversion table (`docs/research/hcmc-admin-units-2025.md`)
- a Claude API key from the Console and its credit, and the operator's `llm.yaml` values: model, effort, token limit and confidence threshold per task, the daily spend cap, current prices, timeouts (before 2.6)
- checking the Console organization's data-retention settings before posts are sent (before 2.6)
- the human check of the golden set (before 2.7)
- ~~the approach for detecting private names~~ decided 2026-11-12: publish only safe text: the summary, which the understand prompt (`understand/3`) and reviewers write without private names, and link titles only from outlet and official sources; phone, plate and email masking on everything published. Person-name spans can come later if the scrubbing audit finds leaks

### Context requests (ingestion and pipeline together)

**Goal:** an item with no place gets more context (comments, the linked article, a linked
post) and is understood again with it, or settles as unplaced with the reason
(`docs/specs/context-requests.md`).

**Why a block of its own:** the work spans both programs: offers, the resolver catalog and
resolvers in ingestion; targets, policy, answer intake and re-understanding in the
pipeline. Each slice below cuts through both, so it is tested end to end, from a request to
its acknowledged answer, rather than one side against an imagined other.

**Order:** after pipeline 2.10. Each slice leaves the loop working end to end for what it
covers.

**Slices:**

| # | Slice | Done when |
|---|---|---|
| C.1 | The loop with a stand-in resolver: the ledger (`comment_requests` becomes `context_requests`, grants), the resolver catalog published by cron sync from the `context` section, URL normalization (one shared case table for Python and Rust), context offers from the platform modules (which also take over the scraper spec from the job runner), the Job seam with source and context adapters, the pipeline's targets, catalog matching, policy and round-0 requests, answer intake (resolved: attach and understand again with `understand/4`; unresolvable: settle), acknowledgement, status and alerts | soak items without a place and recorded offers get requests per resolver with each target's fate recorded; a fake resolver's recorded answers come back as attached contexts (seen in the stand-in Claude's request) or a settled item, every answer acknowledged and never asked again; retries end `failed` after 3; contexts never enter a story, heat or view (built 2026-11-12 with fake resolvers; see the spec's "Built so far (slice C.1)") |
| C.2 | The `article` resolver, and follow-up rounds (links in contexts, within `max_depth`) | recorded real article pages from each outlet give their main text; soak RSS items without a place are placed from their articles; a link in a context gives one more round and no more at depth 1 (built 2026-11-12: extraction on the five outlets' recorded pages; placement with a real LLM to be checked live; see the spec's "Built so far (slice C.2)") |
| C.3 | The `facebook` resolver: a post's comments and posts by link (library `afe9492`, checked live 2026-11-12: comments about 4 requests per post) | recorded real comment and post output (local corpus) ingests under its item and answers its request; account requests are charged only when the resolver has work; a Facebook post without a place gets placed from its comments in a replayed sample (built 2026-11-12, switched off until the operator turns it on; see the spec's "Built so far (slice C.3)") |

### Stage 3: Read data server (Go)

**Slices:**

| # | Slice | Done when |
|---|---|---|
| 3.1 | Server skeleton: configuration, read-only role, health, error format, structured logs | it connects with the server role, can't read outside `read`, and health reports the database (built 2026-11-13 with the read-model snapshot `corpus/snapshots/read-20261113`; see `docs/specs/server-go.md`) |
| 3.2 | Map area (bbox, categories, since) with grid clustering for large boxes | the real snapshot returns the expected places and clusters for central and city-wide boxes (built 2026-11-13; see `docs/specs/server-go.md`, "Map area") |
| 3.3 | Place detail; story detail | a real place returns its real live stories with sources, newest first, and a story its places and history (built 2026-11-13; "near a spot" was built here too and dropped on 2026-11-14, since the map already shows every story in view; see `docs/specs/server-go.md`) |
| 3.4 | City feed with cursor paging; hot areas | paging through the real feed returns every item exactly once (built 2026-11-13: 44 stories in pages of 10; hot areas checked empty on the snapshot and on a scenario cell, none having been hot in the soak; see `docs/specs/server-go.md`) |
| 3.5 | Changes since (from `story_changes`) | replaying a day of the real snapshot's changes gives a client the same state as a fresh load (built 2026-11-13: 62 → 65 stories over the snapshot's last day; see `docs/specs/server-go.md`) |
| 3.6 | API keys, CORS, rate limits, ETags and short cache | unauthorized, rate-limited and cached responses behave as specified (built 2026-11-13; see `docs/specs/server-go.md`, "Keys, CORS, limits and cache") |

**Exit criteria:**
- all queries pass against the real read-model snapshot
- p95 latency ≤ 200 ms for map queries at a realistic load (replayed real query patterns: central bboxes and close-up views of the tested places) on the single host
- role isolation verified
- the interface documented for client developers

**Blocking decision:** the hosting provider for the first deploy (before the exit run).
The TLS proxy is nginx (decided 2026-11-13), set up when moving to production; stage 4
starts without it.

### Stage 4: Client side

**Slices:**

| # | Slice | Done when |
|---|---|---|
| 4.1 | Website map on the Go server: pins and clusters, segments, areas, category filters, story popups with sources, city feed panel | browser tests against the server on the real snapshot render the expected stories for the tested places; post text is never inserted as HTML (built 2026-11-13: OSM tiles for now, Svelte, nginx in front, Vietnamese and English; see `docs/specs/web.md`) |
| 4.2 | Website sync with "changes since"; freshness shown per story | new stories from a running pipeline appear without a page reload |
| 4.3 | Field test: team members use the website in real places | they report whether the map around them shows useful, current information; issues are logged against stages 1–3 |
| 4.4 | Mobile app (after 4.3): the same queries, the chosen framework | the same real-snapshot scenarios pass on device or emulator |

**Exit criteria:**
- the field test shows useful, current information on the map in most real places, as judged by the team
- website scenarios pass on the real snapshot
- for mobile, the same scenarios pass on device

**Blocking decisions:**
- ~~the map tiles~~ decided 2026-11-13: OSM for internal testing and the field test, Google Maps (required by Google's terms for Places results shown publicly) before any public launch
- the mobile framework (before 4.4)

## Testing Decisions

- **A good test feeds a module through its agreed seam and checks only what a caller
  can see.** Expected values come from **real data checked by hand**, never from
  re-computing them the way the code does. Each test fixture names the real source
  and capture time it came from.
- **Seams per stage** (as agreed in each spec):

  | Stage | Seams |
  |---|---|
  | 1. Crons | ingest (main); job runner; cron sync |
  | 2. Pipeline (Rust) | whole pipeline (main); decision engine; normalizer and gate tables; LLM adapter at its HTTP boundary with the Claude API (recorded real responses) |
  | 3. Server | HTTP against a real-snapshot database (main); one end-to-end smoke path |
  | 4. Client | browser scenarios against the server on the real snapshot; device scenarios for mobile |

- **Real data in every stage:**
  - **Stage 1:** recorded real scraper outputs (RSS, Facebook pages, then groups and web).
  - **Stage 2:** stage-1 soak inbox items; the golden set; recorded real Places answers; recorded real Claude API responses.
  - **Stage 3:** the stage-2 read-model snapshot (already scrubbed).
  - **Stage 4:** the same snapshot served by the stage-3 server, plus the live field test.
- **What stands in for live services:**
  - **Allowed:** the human review queue and the LLM fallback are scripted with **real
    answers** (from the golden set, examples and recorded API responses), never
    invented ones. The live Claude API is only called by operator commands
    (`pipeline llm eval`, recording) and in live runs, because every call spends credit. Scrapers in job-runner tests are
    replaced by scripts that **replay real recorded output**.
  - **Never mocked:** the database. Every database test uses the test stack's throwaway
    containerized Postgres + PostGIS.
- **Live acceptance runs** are separate from tests. They run on real sources (stages 1
  and 2), on realistic load (stage 3), or with real people (stage 4), and are judged
  against each stage's exit criteria. Their results are written up in the repo.
- **Prior art:** the prototype's tests (in git history at `d2c4ae5`) used real-looking inputs and asserted outputs
  (extraction parsing; the event pipeline with a fake geocoder; GeoJSON export). This
  plan keeps that style but replaces the made-up inputs with recorded real ones.

## Out of Scope

- LLM providers other than the Claude API, and fine-tuning.
- The ML scorer.
- Push notifications, user accounts and personalization.
- Multi-city support and horizontal scaling.
- CI setup. Tests run in containers through local commands for now; adding CI is a follow-up once
  stage 1 exists.

## Further Notes

- **Why the order is strict:** each stage's real output is the next stage's test data
  (soak inbox → pipeline tests; read-model snapshot → server and client tests), so
  skipping ahead would mean testing on made-up data, which is exactly what this plan
  avoids.
- **Lessons the slices protect:**
  - the RSS date and encoding quirks (1.2)
  - Facebook session loss (1.5)
  - ads in Facebook results (2.3)
  - syndicated news counted as confirmation (2.4)
  - shop-named-after-street and out-of-city geocoding (2.8)
  - personal data in posts (2.11, and masking before the LLM in 2.6)
  - an LLM bill that grows with volume (the spend cap in 2.6; rules in 2.12)
- **Personal data in the corpus:** group and comment fixtures stay local and
  git-ignored. Committed fixtures are from public outlets and pages and are trimmed.
  Read-model snapshots are already scrubbed by the publisher.
- **Running decisions list** (each blocks one slice; see the stages):
  - Facebook accounts and groups
  - the administrative-unit dataset
  - the Claude API key, credit and daily spend cap
  - the golden-set human check
  - name detection for scrubbing
  - the hosting provider
  - map tiles
  - the mobile framework
