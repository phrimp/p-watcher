# Spec: Implementation plan (crons → pipeline → read data server → client)

Status: ready for implementation · 2026-11-06 · stage 2 replanned with the Claude API LLM adapter 2026-11-10 · pipeline in Rust (`docs/specs/pipeline-rust.md`)
Terms: see `GLOSSARY.md`. Implements:
- `docs/specs/system.md`
- `docs/specs/ingestion.md`
- `docs/specs/pipeline.md`
- `docs/specs/containers.md`: everything below runs in containers
- `docs/specs/categories.md`: groups and categories (block "Categories", 2026-11-24)
- `docs/specs/facebook-anonymous.md`: addendum to the ingestion spec, Facebook read logged out
  first (block "Facebook anonymous mode (addendum)", 2026-11-25)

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

### Categories (pipeline, server and web together)

**Goal:** every item gets a group (`news`, `whats_on`, `classified`, `flagged`) and a
category in it, chosen by understanding from a list in configuration that the AI can
propose additions to. Listings and events stop being thrown away or mixed into news;
residents choose what they see; people and contacts from listings are kept in a private
schema for the future people tables (`docs/specs/categories.md`).

**Why a block of its own:** it changes the pipeline (gate, masking, understanding, stories,
publisher, a private schema), the server's filters and the web's chips, and each slice
must leave all three working.

**Order:** after stage 4 slice 4.1. K.1 changes no behaviour (every item stays `news`), so
it can land at once; the gate change (K.2) waits for `understand/5` (K.3), so that ads
are never let through to a prompt that can't classify them. The backfill (K.5) runs once
K.3's eval passes, and its output is the snapshot K.7 and K.8 test on.

**Slices:**

| # | Slice | Done when |
|---|---|---|
| K.1 | Groups in code, `config/categories.yaml` (reloadable, hash in the `understand` stage version, lifetimes moved from `stories.yaml`), the one-time migration of the 8 ids to `news/*` (decisions, examples, rule templates, stories, golden set, read model), the published `categories` view | the whole-pipeline test on the soak gives the same stories as before with `news/*` ids; an edit removing a used category is refused at reload with the last copy kept; the server's hard-coded list is still in place and answers bare ids (built 2026-11-24; bare ids are still read as `news/*` in answers until K.3, since `understand/4` gives them; see the categories spec's "Built so far (slice K.1)") |
| K.2 | Numbered masking tokens and the token map; the `private` schema, `item_people` / `item_contacts`, roles `admin_reader` / `observe_admin`, pipeline INSERT/DELETE only; spam patterns with `flagged/*` categories and regex contacts (`gate_regex`); flagged items skip understand and every later stage | the LLM request for a real listing carries `[số điện thoại 1]`, never a number; a real spam item (local corpus) is accepted as `flagged/*` with its contacts in `private` as +84 values, read as `observe_admin`; the pipeline and server roles can't SELECT `private`; flagged items appear in no view (built 2026-11-25, on public items with reserved numbers: no local corpus here, so the real-listing and real-spam checks are format items until `corpus-local` cases are added; pipeline writes `private` only through a `SECURITY DEFINER` function; see the categories spec's "Built so far (slice K.2)") |
| K.3 | `understand/5`: group, category, `proposed_category`, `people`, the ad-signal hint, the summary rule for contacts; validation (category in group, people per group, known tokens); review form with the same fields; `docs/understand-guide.md`; about 60 hand-labelled classified, what's-on and flagged items in the golden set; then `ad` stops being a quarantine reason | recorded real `understand/5` answers for the Threads and Facebook-search items give the expected group, category and people rows; an unknown token sends the answer to review; `pipeline llm eval` meets the spec's gates (news agreement not below `understand/4`; group ≥ 90%, category ≥ 80%, contacts recall ≥ 90%) and is written up in `docs/evals/`; only after that is the gate's `ad` quarantine switched off (partly built 2026-11-28: the prompt, schema, hint, validation, people rows, flagged answers, proposals stored, review form, guide and the eval's new measures, tested with written answers on format items; an unknown token goes to review. Open: no real `understand/5` answer recorded and no eval run (paid, operator-run), no hand-labelled items (blocking decision), `ad` still quarantines; see the categories spec's "Built so far (slice K.3)") |
| K.4 | Story assembly by group (one-item stories for `whats_on` and `classified`, a duplicate refreshes its story, a story moved to `flagged` withdrawn), group lifetimes, heat counting `news` only, context policy per group, group in `live_stories` / `live_places`, per-source group shares in the metrics | in the whole-pipeline test, two reposts of a real room listing give one story that lives 72 h after the second; a real exhibition expires 24 h after its start; a classified never joins a news story nor makes an area hot; metrics show the group shares for the Threads sources (built 2026-11-28; tests written on format items on a Threads source, **not run**: Docker was down, so only the pure tests, fmt and clippy ran. Decision: the answer has no start, so an event's start is its first report; migration `20261128200000_story_groups.sql` adds `group` to the live views as last columns; after review: a replay that makes an item a copy withdraws it, a listing's dedupe window runs from its latest repost (`dedupe-2`), story changes take the assembler's lock; see the categories spec's "Built so far (slice K.4)") |
| K.5 | Backfill: gate replay of the last 14 days' `ad`-only quarantines, understand replay of the last 14 days' `news/other`, both as batches under the cap, with a dry-run count and cost | the dry run reports counts and estimated cost; the batches finish within the cap; a new scrubbed read-model snapshot is taken from the result (command built 2026-11-28, **not run**: `observe-pipeline backfill dry-run / run [--part] [--source] [--since]`, three parts as batch replays of only their items (`ad_only` from the gate, asked with the signals the gate gives now; `news_other` from understand, without items `understand/5` or a person already answered or with an open question; and `regroup` from the duplicate detector for listings assembled by `assemble-1`); the run is refused until `llm.yaml` asks `understand/5` with a batch section and the new `quality.yaml` switch `ad.quarantine` is `false`, and also with no cost basis (the estimate goes by `understand/5`'s live calls, or `understand/4`'s × 1.5 until there are 20) or past the cap. The database tests are written, not run (Docker was down); only the pure tests (preconditions, the plan's refusals, the gate switch and its warning), fmt and clippy ran. Open: the real run, its batches within the cap, and the snapshot, all operator steps after K.3's eval; see the categories spec's "Built so far (slice K.5)", which has the runbook) |
| K.6 | `pipeline categories proposals / approve / reject / flagged`; approve writes `categories.yaml` and replays the proposers; learned templates for the three people groups must extract `people`, and the golden-set check compares it | on replayed real items, a slug proposed ≥ 5 times in 7 days is listed with samples; approving it moves those items into it; `--into` moves them into an existing category and the slug isn't listed again; a template without people extraction for `classified` fails validation (built 2026-11-28: `observe-pipeline categories proposals / approve [--into] / reject / flagged`; approve writes one line into `categories.yaml` atomically and replays the proposers through the replay machinery (`proposers:<group>/<slug>`), live or as a batch above 50, under an advisory lock; a worker whose list lags an approval makes the item wait (transient) instead of filing it under `other`; `--into` is settled by the understand stage with no new LLM call; templates for the people groups must extract `people`, no rule answer can carry a real phone or email, and the validator, shadow trials, audits and golden check compare people and proposals; `pipeline-ops` alone mounts `config/` writable. Only the pure tests ran: the template refusal and the file write passed; the database tests (`tests/category_proposals.rs`, `tests/learning.rs`) are written, **not run** (Docker was down), on format items with written answers. Open: the real-items check (after K.3's eval and K.5's backfill); see the categories spec's "Built so far (slice K.6)") |
| K.7 | Server: `groups` (default `news`), full ids, bare ids for one release with `Deprecation`, `/v1/categories` from the read model, 400 on unknown ids | on the K.5 snapshot: no-filter calls return only news, as before; `groups=classified` returns the real listings; cluster counts include new categories; an unknown id is a 400 (built 2026-11-28 on the 2026-11-13 snapshot with a groups fixture on top, `corpus/snapshots/read-20261113-groups`, standing in for K.5's; the group is read from the category id, so it needs no K.4 column; the HTTP tests are written but not yet run: Docker was down, only the selection rule's unit test and `go vet` ran; see the categories spec's "Built so far (slice K.7)") |
| K.8 | Website: group toggles (news on), chips from `/v1/categories`, classified popups and feed rows with source link | browser scenarios on the K.5 snapshot: listings hidden by default, shown with the toggle, filtered by chip; no phone number appears in any rendered popup (built 2026-11-28 on the same groups fixture; type check, unit tests and build pass, the browser scenarios are written but not yet run: Docker was down; see the categories spec's "Built so far (slice K.8)") |

**Exit criteria (7-day run on the live inbox after K.8):**
- items quarantined as `ad`: 0; items settled by spam patterns reported per source
- on the golden set: group agreement ≥ 90%, category agreement ≥ 80%, news category
  agreement no lower than before
- 0 contacts (phone, email, handle) in an audit of 200 published classified and what's-on
  stories
- the server and pipeline roles verified unable to read `private`
- LLM spend within the daily cap every day, with the share of understand calls per group
  reported
- at least one proposal reviewed (approved, merged or rejected) through the commands

**Blocking decisions:**
- who holds `observe_admin` (before K.2 runs on the live inbox); ~~retention of `private`~~ decided 2026-11-24: kept forever
- the hand-labelling of the new golden-set items (before K.3's eval)

### Facebook anonymous mode (addendum)

**Goal:** Facebook pages, and the `facebook` resolver, are read logged out first, through the
library's anonymous mode, and fall back to an account only when Facebook refuses
(`docs/specs/facebook-anonymous.md`; research in
`docs/research/facebook-logged-out-scrapers.md`).

**Why an addendum:** it changes ingestion only (pool, job, scraper, resolver, status) and
adds no stage. It builds on stage 1 and context requests C.3, which are already built.

**Order:** independent of the Categories block; it can land at any time. F.1 first: the pin
change touches the logged-in path, which must stay working before anything is built on it.

**Slices:**

| # | Slice | Done when |
|---|---|---|
| F.1 | Library pin `afe9492` → `aee8650` (`pyproject.toml`, both lock files) | the existing `facebook_page` and `facebook` resolver tests and recorded samples pass; if the post shape changed, the parser reads both shapes and stored payloads still replay (built 2026-11-25: the timeline post shape is unchanged apart from videos' `play_count`, which isn't read; the library's new `RateLimitExceededError` exits 3 in the scraper and resolver; the private-corpus samples were not present to run) |
| F.2 | Anonymous scraper: mode from the leased credential file, anonymous state file, the refusal kinds → exit 3 with a warning line, partial output kept; `facebook_anon` pool in `observe-register-account`; one live anonymous read of `tintucvtv24` saved as a sample | the live sample parses to the same raw item shape; each refusal kind (recorded responses) exits 3 with its warning and keeps the posts already read; the cursor moves only when a read reaches stored posts (built 2026-11-28: an egress file reads logged out with `anonymous-<file stem>.state.json`; the request counter detects, logged out only, a GraphQL "Unauthorized logged out query" or "Rate limit exceeded" (1675004 stays exit 3), a redirect to `/login`, the "blocked by our security systems" page, a page carrying only the login form's query, and HTML where GraphQL answers JSON; each exits 3 with `observe-warning: <ref>: anonymous read refused (<kind>): <Facebook's text and code>`, keeping the posts already written and no cursor line. Decision: logged out with a stored cursor, a timeline that ends before reaching a stored post also exits 3 (kind `timeline_ended`), since what Facebook serves logged out may stop at the newest post; a first run still sets the cursor. `observe-register-account --platform facebook_anon` takes an egress file under `/secrets/facebook_anon/` (new compose mount; `mkdir secrets/facebook_anon`). The refusal responses are reconstructed from the library's error parsing and tamnd/facebook-cli, not recorded (`tests/ingest/facebook_anon_responses.py`). After review (2026-11-28): logged out, "Your request couldn't be processed" exits 3 (`request_refused`) instead of being retried until the budget is spent, and so does a read writing no post (`empty`, or `budget_spent`); the login check no longer matches usernames like `/loginvn`, and the interstitial check reads HTML only. **Pending:** the live anonymous read of `tintucvtv24` and its saved sample, then replacing the reconstructed responses with recorded ones. **Open for the trial:** `EmptyNodeError`, `DocIdStillInvalidError` and `SchemaChangedError` exit 1 logged out and never fall back) |
| F.3 | Job fallback: `ScraperSpec.fallback_pool`, attempts 1 and 2, `ingest.fetch_attempts`, status split by pool and the anonymous success rate line | through the Job seam with fake scrapers and pools: exit 3 falls back and both attempts are recorded; a cooling `facebook_anon` goes straight to an account; exit 0, 1, 2, 4 never fall back; neither pool gives `skipped_no_account` and the alert (built 2026-11-28: `facebook_page` leases `facebook_anon` then `facebook_page`; migration `20261128000000_fetch_attempts.sql`; every source and context job writes one row per attempt, a skipped one with `skipped_reason` from `accounts.unavailable_reason`; a timeout never falls back; the skip path now runs the alert check, so a dead account's alert fires on that run; status prints requests per source split by pool and a `FALLBACK POOLS` line per platform (and per resolver) with a fallback, the refusal kinds read from the warning kept in attempt 1's error. The database tests (`tests/ingest/test_job_fallback.py`) were written but not run: no Docker daemon on the build machine; run `make test-python` before relying on them. After review (2026-11-28): page-specific refusals (`timeline_ended`, `empty`, `budget_spent`, the resolver's `post_login_required`) fall back but report `ok` to the egress, address-level ones cool it (`observe/ingest/refusals.py`; a coordinator decision pending the user's confirmation, in the spec); `make up`/`cron`/`ops` and the smoke and ops-check scripts create `secrets/facebook_anon`, and the README has an upgrade note; status labels refusals by kind and counts fallbacks that had an account, and shows a resolver's line only while it is enabled. **Open for the trial:** `EmptyNodeError`, `DocIdStillInvalidError` and `SchemaChangedError` exit 1 logged out and never fall back) |
| F.4 | The `facebook` resolver on the same pair of pools | recorded anonymous comment output answers its requests; a refusal falls back to an account; a short comment list doesn't (built 2026-11-28: `Resolver.fallback_platform`; the `facebook` resolver reads logged out with an egress file, maps `LoginRequiredError` to exit 3 logged out (still `private` logged in) with the same warning line, and defers the requests left; the context job runs attempt 2 on the deferred requests only, and with no fallback account lets them go uncounted. The "recorded" anonymous comment output is reconstructed (20 comments a post), not recorded. Context-job tests (`tests/ingest/test_context_job_fallback.py`) not run, as for F.3. Still `enabled: false` until the 24-hour trial; the 1675004 mapping and the `facebook_anon` budget remain open. After review (2026-11-28): a login-required post is `post_login_required` (no cooling), a budget spent before any answer exits 3, a skipped attempt 1 no longer shows in a refused attempt 2's error, and each retried request keeps the reason of the attempt that left it. **Open for the trial:** as F.3, the exit-1 library errors logged out) |

**Exit criteria (24 hours on the 5 pages at their intervals after deploy):**
- every due run ends `ok`, except runs where both pools were unavailable
- no `observe-warning` lines about a gap in a page's timeline
- the anonymous success rate, fallbacks by refusal kind, and `facebook_page` account requests
  per hour against the week before, written up in
  `docs/research/facebook-logged-out-scrapers.md`
- the 1675004 mapping decided (exit 3 or 4)
- then the operator decides whether to turn the `facebook` resolver on

**Blocking decisions:**
- the 1675004 mapping (by the end of the trial)
- the `facebook_anon` hourly budget (30 to start; set again after the trial)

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
  - who holds `observe_admin` (categories K.2)
  - the 1675004 mapping and the `facebook_anon` budget (Facebook anonymous mode trial)
