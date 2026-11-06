# Spec: Implementation plan (crons → pipeline → read data server → client)

Status: ready for implementation · 2026-11-06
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
19. As an operator, I want the website tested by real people in real places ("tap a spot") before the mobile app starts, so that the product question is answered early.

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

**Slices:**

| # | Slice | Done when |
|---|---|---|
| 2.1 | `pipeline` schema; stage runner (states, claiming, retries, dead letter, replay, lineage) | items from the stage-1 soak move through stub stages; failures isolate per item; replay resets a range |
| 2.2 | Normalizer (folding, abbreviations, teencode, old ↔ new administrative names, time flags) | labelled real sentences from the corpus give the expected fields |
| 2.3 | Quality gate (reloadable configuration, verdicts, reason codes, per-source metrics) | the 2026-11-03 Facebook ads and other labelled real items get the expected verdicts; per-source figures computed from the soak |
| 2.4 | Duplicate detector | real syndicated stories across outlets (e.g. the same Bộ Công an press briefing in Tuổi Trẻ, Thanh Niên and SGGP) are linked to one canonical item |
| 2.5 | Decision engine core: routing, rule store, signatures, fallback chain with the **human review queue** as fallback, example store | real soak items without rules go to review; answers are stored as examples; hand-written seed templates (EVN outage notices, VOV traffic reports) handle their formats |
| 2.6 | Place resolver: Places adapter + record/replay, aliases, negative aliases, candidates to `pick_candidate` | recorded real Places answers resolve the tested places (An Sương, An Phú, Thủ Thiêm square and bridge, Hàng Xanh, Võ Chí Công…); Thọ Quang → not in the city; a chosen candidate becomes an alias example |
| 2.7 | Story assembler: grouping, uncertain pairs to `same_story`, lifecycle, corroboration with source trust | real multi-source stories (the ECCO closure, the An Phú posts) group correctly; official-source confirmation works |
| 2.8 | Signals: heat with split weights, hot areas, `hot_until`, comment requests | replayed soak data produces the expected heat; `hot_until` reaches source state |
| 2.9 | Read model publisher: versioned views, scrubbing | views match hand-checked expectations for a soak sample; phone numbers, plates and names from real ads and posts never appear |
| 2.10 | Learning loop: learner, validator with the golden set, shadow, approval, audit, demotion | on replayed real examples, rules are proposed, shadowed, approved and audited per the pipeline spec |

**Exit criteria (7-day run on the live inbox, with human review as the fallback):**
- **On the golden set:** category accuracy ≥ 90%; place resolution: wrong pins < 5%, and "not in the city" correct ≥ 95%
- **Scrubbing:** 0 personal-data leaks in an audit of 200 published stories
- **Freshness:** publication → read model measured and reported per tier (target ≤ 15 min, excluding review delay)
- **Rules:** coverage reported daily per task, with at least the seed templates and learned aliases active
- **Lineage:** every published story traces back to its inbox items

**Blocking decisions:**
- the source of the 2025 administrative-unit changes (before 2.2)
- confirming human review as the fallback until an LLM is chosen (before 2.5)
- the approach for detecting private names (before 2.9)

### Stage 3: Read data server (Go)

**Slices:**

| # | Slice | Done when |
|---|---|---|
| 3.1 | Server skeleton: configuration, read-only role, health, error format, structured logs | it connects with the server role, can't read outside `read`, and health reports the database |
| 3.2 | Map area (bbox, categories, since) with grid clustering for large boxes | the real snapshot returns the expected places and clusters for central and city-wide boxes |
| 3.3 | Near a spot; place detail; story detail | "near a spot" at real tested places (Hàng Xanh, An Phú) returns their real stories, newest first |
| 3.4 | City feed with cursor paging; hot areas | paging through the real feed returns every item exactly once |
| 3.5 | Changes since (from `story_changes`) | replaying a day of the real snapshot's changes gives a client the same state as a fresh load |
| 3.6 | API keys, CORS, rate limits, ETags and short cache | unauthorized, rate-limited and cached responses behave as specified |

**Exit criteria:**
- all queries pass against the real read-model snapshot
- p95 latency ≤ 200 ms for map and "near a spot" queries at a realistic load (replayed real query patterns: central bboxes and taps at the tested places) on the single host
- role isolation verified
- the interface documented for client developers

**Blocking decision:** the hosting provider for the first deploy (before the exit run).

### Stage 4: Client side

**Slices:**

| # | Slice | Done when |
|---|---|---|
| 4.1 | Website map on the Go server: pins and clusters, segments, areas, category filters, story popups with sources, city feed panel, "tap a spot" | browser tests against the server on the real snapshot render the expected stories for the tested places; post text is never inserted as HTML |
| 4.2 | Website sync with "changes since"; freshness shown per story | new stories from a running pipeline appear without a page reload |
| 4.3 | Field test: team members use the website in real places | they report whether "tap a spot" shows useful, current information; issues are logged against stages 1–3 |
| 4.4 | Mobile app (after 4.3): the same queries, the chosen framework | the same real-snapshot scenarios pass on device or emulator |

**Exit criteria:**
- the field test shows useful results in most real taps, as judged by the team
- website scenarios pass on the real snapshot
- for mobile, the same scenarios pass on device

**Blocking decisions:**
- the map tiles: Google Maps (required by Google's terms for Places results shown publicly) or OSM for internal testing only (before 4.1)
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
  | 2. Pipeline | whole pipeline (main); decision engine; normalizer and gate tables |
  | 3. Server | HTTP against a real-snapshot database (main); one end-to-end smoke path |
  | 4. Client | browser scenarios against the server on the real snapshot; device scenarios for mobile |

- **Real data in every stage:**
  - **Stage 1:** recorded real scraper outputs (RSS, Facebook pages, then groups and web).
  - **Stage 2:** stage-1 soak inbox items; the golden set; recorded real Places answers.
  - **Stage 3:** the stage-2 read-model snapshot (already scrubbed).
  - **Stage 4:** the same snapshot served by the stage-3 server, plus the live field test.
- **What stands in for live services:**
  - **Allowed:** the human review queue is scripted with **real answers** (from the
    golden set and examples), never invented ones. Scrapers in job-runner tests are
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

- Choosing the LLM provider and model. Stage 2 ships with human review as the
  fallback. Adding an LLM adapter is a later slice behind the existing fallback-chain
  seam.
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
  - shop-named-after-street and out-of-city geocoding (2.6)
  - personal data in posts (2.9)
- **Personal data in the corpus:** group and comment fixtures stay local and
  git-ignored. Committed fixtures are from public outlets and pages and are trimmed.
  Read-model snapshots are already scrubbed by the publisher.
- **Running decisions list** (each blocks one slice; see the stages):
  - Facebook accounts and groups
  - the administrative-unit dataset
  - human-review fallback confirmation
  - name detection for scrubbing
  - the hosting provider
  - map tiles
  - the mobile framework
