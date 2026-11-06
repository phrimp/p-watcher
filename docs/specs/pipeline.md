# Spec: Data pipeline (inbox → read model)

Status: ready for implementation · 2026-11-06
Terms: see `GLOSSARY.md`. Input contract: the inbox defined in `docs/specs/ingestion.md`.
This replaces §6–§12 of `docs/design-v0.3.md`.

## Problem Statement

Envelopes from many sources land in the inbox: Facebook pages and groups, news RSS,
websites, and later TikTok, Telegram and Zalo. On their own they aren't information
about the city.

**The prototype showed what goes wrong:**
- Most raw items are ads, off-topic, outside HCMC, or copies of each other.
- Places are written in many ways, with old and new post-merger names.
- The same news arrives from many pages.
- Nothing distinguishes a one-person rumour from an official notice, or an ongoing
  incident from one that's over.

**Understanding a post, resolving its places and grouping it into stories** needs
judgement that only a person or an LLM gives reliably. Sending every item to an LLM
forever is slow, costs money that grows with volume, and can't be audited. The
prototype's single `build` command reprocessed everything on every run, couldn't
resume after a failure, and couldn't explain where a map pin came from.

## Solution

A pipeline of stages turns inbox items into a trustworthy, private-by-default read
model of what's happening in the city:

**normalize → quality gate → find duplicates → understand → resolve places → assemble stories → signals → publish**

**Item lifecycle:** every item version moves through these stages with recorded
states. A failure affects only that item, any stage can be replayed over history, and
every published fact traces back to its source posts.

**The three judgement stages** (understanding, place resolution, story assembly) all
use one **decision engine**:
- It first applies a known **rule**: a template for a recurring post format, an
  **alias** for a place already resolved, or a remembered same-story judgement.
- When no rule fits, it falls back to an LLM (or, until an LLM is chosen, to human
  review).
- From repeated fallback results it **learns new rules**, which must pass a golden
  test set and agree with the fallback in shadow mode before they act alone. Active
  rules are spot-checked continuously.

Fallback calls fall over time as the city's recurring formats and places are learned,
and every decision can be audited.

## User Stories

### City information consumer (through the Go data-access server)

1. As a city resident, I want to see what's happening at a place on the map with the newest stories first, so that I know the current situation there.
2. As a city resident, I want each story to show how many independent sources reported it and whether an official source confirmed it, so that I can tell a rumour from confirmed news.
3. As a city resident, I want stories to show their state (emerging, confirmed, being updated, resolving, closed), so that I know whether a problem is still happening.
4. As a city resident, I want news with no specific place (tide warnings, new traffic rules, outage schedules) in a city feed, so that useful information isn't lost because it has no pin.
5. As a city resident, I want road stretches shown as lines and ward-wide events as areas, so that the map matches what the post describes.
6. As a city resident, I want expired stories to disappear on their own, so that the map shows only current information.
7. As a city resident, I want phone numbers, licence plates and private people's names removed from what I see, so that the service doesn't expose personal data.
8. As a city resident, I want links to the original posts and articles, so that I can read the source myself.
9. As a mobile or web client, I want a small, stable set of read views (live places, live stories, city feed, hot areas), so that pipeline changes don't break the app.

### Operator: pipeline running

10. As an operator, I want each inbox item version to move through named stage states, so that I can see where any item is and why.
11. As an operator, I want a failure in one item to affect only that item, so that one bad post never stops the pipeline.
12. As an operator, I want failed items retried a few times with backoff and then moved to a dead-letter state with the error, so that transient errors heal and persistent ones are visible.
13. As an operator, I want to replay one stage (or every stage from a given one) for a source and time range, so that a rule or code fix is applied to history.
14. As an operator, I want every stage's output to record which stage version produced it, so that replays and bugs can be traced.
15. As an operator, I want every published fact traced back to the inbox items and source posts behind it, so that I can explain any pin or story.
16. As an operator, I want the pipeline to process items as they arrive, so that time from publication to the map is minutes, not one big batch.
17. As an operator, I want each stage's outputs keyed by item version, so that re-running a stage never creates duplicates.

### Operator: normalization and quality

18. As an operator, I want one normalizer to turn every item into folded text with abbreviations expanded (Q.1, P.5, Đ., QL, TP), so that every later stage sees the same standard text.
19. As an operator, I want old and new ward and district names after the 2025 merger mapped to each other, so that posts using either name land on the same place.
20. As an operator, I want common teencode and shorthand normalized ("ko", "dc", "nc", "đg"), so that informal posts match the same rules as formal ones.
21. As an operator, I want suspicious times flagged (in the future, or far older than the post's fetch time), so that bad dates don't put stale items on the live map.
22. As an operator, I want every item to get a quality verdict (accepted with a score, or quarantined with reason codes such as ad, empty, too_short, stale, out_of_scope, spam, future_time), so that every exclusion is explainable.
23. As an operator, I want quarantined items kept, not deleted, so that I can release them after a quality rule fix.
24. As an operator, I want quality rules defined in a configuration file that reloads without a deploy, so that I can tune ad patterns and thresholds quickly.
25. As an operator, I want daily per-source figures (accepted %, ad %, out-of-scope %, duplicate %, placed %, stories contributed), so that I can decide which sources are worth following.
26. As an operator, I want near-identical copies of the same article or post linked to one canonical item, so that reposts are understood and geocoded once.
27. As an operator, I want copies counted as spread but not as independent confirmation, so that ten reposts of one article don't look like ten witnesses.

### Operator: decision engine (understand, resolve, assemble)

28. As an operator, I want items handled by an active rule when one matches confidently, so that recurring formats cost no LLM call.
29. As an operator, I want items with no fitting rule sent down the fallback chain (rules → ML scorer, later → LLM → human review), so that every item still gets a decision.
30. As an operator, I want human review used only for LLM results below a confidence threshold (and, until an LLM is chosen, as the fallback itself), so that people spend time only where the machine is unsure.
31. As an operator, I want every fallback decision stored as a labelled example, so that the system learns from every LLM call and human review.
32. As an operator, I want the system to propose a new rule after 5 fallback results with the same signature whose outputs agree, so that recurring formats become rules automatically.
33. As an operator, I want proposed rules to be declarative data the engine interprets, never executable code, so that learned rules are safe to store, compare and roll back.
34. As an operator, I want a new rule to pass the golden set without breaking any existing correct result, so that learning never makes accuracy worse.
35. As an operator, I want a passing rule to run in shadow mode next to the fallback until it agrees on at least 95% of at least 20 items, so that it proves itself on live data before acting.
36. As an operator, I want to approve a shadow rule before it becomes active (for now), so that a person checks every rule that will act alone.
37. As an operator, I want about 5% of rule-handled items (10% in a rule's first week) also sent to the fallback, so that each active rule's precision keeps being measured.
38. As an operator, I want a rule whose measured precision drops below 90% demoted to shadow automatically, so that a source changing its format doesn't keep producing wrong results.
39. As an operator, I want learned rules to start scoped to one source and be widened to a platform or globally only after proving themselves on at least 2 sources, so that one source's format isn't assumed everywhere.
40. As an operator, I want the most specific matching rule to win (source over platform over global, then higher precision), so that conflicts resolve predictably.
41. As an operator, I want to write rules by hand in the same format, seeded from reviewed configuration files, so that known formats (EVN outage notices, VOV traffic reports) work from day one.
42. As an operator, I want each rule to keep its provenance (examples, author or model, version) and live precision and coverage figures, so that I can see why it exists and how well it works.
43. As an operator, I want to list, inspect, approve, reject and retire rules from the command line, so that rule management needs no extra tooling.
44. As an operator, I want daily figures on the share of decisions made by rules versus fallback per task, so that I can see LLM cost falling as rules are learned.

### Operator: places

45. As an operator, I want a place mention resolved to one place, to a set of candidates for the fallback to choose from, or to "not in the city", so that wrong-city and ambiguous names never become wrong pins.
46. As an operator, I want every chosen candidate remembered as an alias (normalized place text + district → place), so that the same wording is resolved instantly next time.
47. As an operator, I want negative aliases ("âu thuyền Thọ Quang" → not in the city), so that out-of-city names are rejected without calling Places again.
48. As an operator, I want duplicate names in the merged city told apart by district or ward ("Bạch Đằng" in Q1 vs Thủ Dầu Một), so that the merger doesn't misplace pins.
49. As an operator, I want each real place identified by its Places id and stored as a PostGIS point or area, so that every spelling of a place lands on one pin.

### Operator: stories and signals

50. As an operator, I want posts grouped into stories by a fixed algorithm (shared place or within 300 m, time window, similar text), with only uncertain pairs sent to the decision engine, so that grouping is predictable and LLM calls are rare.
51. As an operator, I want same-story judgements remembered for their pair signature, so that the same uncertain pair isn't judged twice.
52. As an operator, I want a story to become confirmed with 2 or more independent sources or 1 official source, so that trust is computed the same way everywhere.
53. As an operator, I want a story to move to resolving when reports say it's over ("đã thông xe", "nước rút") and to closed after its lifetime, so that ended incidents stop looking live.
54. As an operator, I want each source to carry a trust level (official, outlet, community, unknown) in the source registry, so that corroboration weighs sources properly.
55. As an operator, I want heat computed per area with each post's weight split across its places, so that one post naming five places doesn't create five times the heat.
56. As an operator, I want hot areas to set `hot_until` for their linked sources, so that ingestion polls busy places faster without manual action.
57. As an operator, I want posts that have no location but have comments queued for comment fetching, so that comment threads can fill in the place.

## Implementation Decisions

### Stage runner

- **Lifecycle:** one item lifecycle per inbox item version. The states are the
  stages' output states:
  - `new → normalized → accepted | quarantined`
  - `accepted → canonical | duplicate`
  - `canonical → understood → resolved → assembled`
  - any state → `failed` → `dead`
- **Claiming:** each stage is a worker that claims items in its input state with row
  locking that skips rows already locked, so stages run in parallel safely.
- **Writing:** a stage writes its output keyed by item version (upsert), then advances
  the state in the same transaction.
- **Failures:** retry up to 3 times with exponential backoff, then `dead` with the
  error kept.
- **Versioning:** every stage has a version string recorded on its outputs.
- **Replay:** resets items in a source and time range back to a stage's input state,
  and records why.
- **Lineage:** stories, mentions and places link to item versions, and item versions
  link to inbox rows. A published fact can be followed back to raw posts.

### Normalizer

`normalize(envelope) → normalized item`, which contains:
- folded text (lowercase, accent-free)
- display text with emoji and hashtags moved to separate fields
- expanded abbreviations and teencode
- detected administrative names, each mapped to both its old and new name
- flags: future time, stale relative to fetch, contains phone numbers, contains
  plates, very short, non-Vietnamese

**Reference data:**
- an administrative-unit table of the 2025 ward and district changes for HCMC (old
  name ↔ new name, parent unit)
- an abbreviation and teencode list kept in configuration

### Quality gate

**Verdict:** `assess(normalized item, source) → accept(score 0–1) | quarantine(reason codes)`.

**Rules:** live in a reloadable quality configuration file:
- ad patterns: phone numbers, price patterns, "cho thuê", "chính chủ"…, with 2 or more hits → `ad`
- minimum length
- staleness limit
- HCMC scope hints, required only for sources whose scope is `national`
- spam patterns

**Quarantine:** quarantined items stay stored with their reasons. Release is a replay
from the gate.

**Metrics:** per-source daily rollups of verdicts and reasons, plus later-stage results
(placed %, stories contributed).

### Duplicate detector

- **Fingerprint:** shingles of the folded text, using a near-duplicate signature.
- **Window:** compared against canonical items from the last 72 hours.
- **Above the similarity threshold:** the item is marked `duplicate` and linked to the
  canonical item (the earliest). Copies skip understanding and resolution.
- **How copies count:** a copy counts as *spread* on the canonical item's story, never
  as an independent source.

### Decision engine (shared by understand, resolve, assemble)

**Interface:** `decide(task, input) → result with confidence, decided_by (rule id | fallback adapter), audit flag`.

Tasks:
- `understand`: canonical item → category, summary, mentions[role], status, `expires_hint`, `needs_location`, person-name spans for scrubbing
- `pick_candidate`: mention + Places candidates → index | none | not_in_city
- `same_story`: item + candidate story → same | different

**Signature:** source id plus a skeleton of the folded text with these masked:
- numbers, dates and times
- URLs
- recognised place and administrative names

Items with the same form share a signature even when their values differ. The router
uses it to find candidate rules quickly; the learner uses it to group examples.

**Rule kinds:**

| Kind | Task | What it does |
|---|---|---|
| **template** | `understand` | match conditions + extraction + output template |
| **alias** | `pick_candidate` / resolver | normalized place text + district → place id or not-in-city |
| **judgement** | `same_story` | remembered answer for a pair signature |

**Rule record:**
- id, task, kind
- scope: source, platform or global
- match conditions
- extraction spec
- output template
- confidence
- state: `candidate`, `shadow`, `active` or `retired`
- provenance: example ids, and the author (human or model id)
- version
- live precision, coverage and audit counts
- created, approved and retired timestamps

**Rule language (declarative, interpreted by the engine, never executed as code):**
- **Match:** `all` / `any` / `not` over:
  - source or platform in a set
  - folded text contains terms
  - regex
  - signature equals
  - length range
  - has a place-list hit
- **Extract:**
  - regex named captures
  - list splitting (comma or semicolon)
  - administrative-name lookup
  - time-range parsing
- **Output:** a template referencing the captures.

**Routing:** the active rules for the task and signature are checked from most to least
specific (source, then platform, then global), then by higher precision. The first
match with confidence at or above the task threshold wins.

**Fallback chain:** rules → ML scorer (later) → LLM adapter → human review queue.
- Human review handles LLM results below the confidence threshold.
- While no LLM is configured, the human review queue is the LLM's slot in the chain.
- Each adapter returns the same task output, and every fallback result is stored in
  the example store.

**Learner:** when the example store has at least 5 fallback results with the same
task and signature whose outputs agree on their shape, it asks the rule-writing
adapter to propose a rule:
- the LLM later; until then, the human reviewer
- the new rule is scoped to that source

**Validator:**
- **Golden set:** a candidate must pass it without breaking any golden item that
  existing rules already get right. It must also match its own examples.
- **Shadow:** if it passes it enters shadow, where it runs next to the fallback. At
  ≥ 95% agreement on ≥ 20 items, it's ready for approval.
- **Approval:** human approval moves it to active. Once around a month of precision
  data supports it, source-scoped rules may auto-promote.
- **Audit:** active rules send 5% of their items (10% in the first week) to the
  fallback as audit samples. Precision below 90% demotes the rule to shadow.
- **Widening scope:** a rule may be proposed for platform or global scope only after
  matching active rules exist on 2 or more sources.

**Hand-written rules:** use the same format. They're kept in reviewed configuration
files and loaded into the rule store, with the human as author. They follow the same
validation, except shadow can be skipped with explicit approval.

**Golden set:** labelled items, starting from the prototype's reviews and growing with
every human review. It's versioned, and every rule change runs against it.

### Place resolver

**Interface:** `resolve(mention) → Place | Candidates | NotInCity`.

**Order:**
1. aliases (`active`)
2. Places Text Search, restricted to the HCMC area, with automatic name matching (the
   prototype's rules, in git history at `d2c4ae5:observe/geocode.py`: address before display name, house numbers and street or
   intersection words removed, whole words only)
3. candidates go to `decide(pick_candidate)`, and the choice becomes an alias example

**Places:**
- **Storage:** stored as PostGIS points, or areas for wards and districts (a circle for
  now; boundaries later).
- **Identity:** a point is keyed by its Places id; an area by its normalized
  administrative name.
- **Query building:** uses the normalizer's old ↔ new administrative names and the
  mention's district.

**Cache:** Places responses are cached by query; misses expire after 1 day.

### Story assembler

**Candidate stories for a canonical item:** live stories that share a site, segment or
area place with it, or have a point within 300 m, where:
- the categories are compatible (`incident` ↔ `traffic`)
- the item falls within the time window (6 h for incident and traffic, 24 h otherwise)

**Scoring:** text similarity (character trigrams) decides:
- a clear match (above the upper threshold)
- clearly new (below the lower threshold)
- uncertain in between, which goes to `decide(same_story)`

**Lifecycle:**
- `emerging` (1 independent source)
- → `confirmed` (≥ 2 independent sources, or 1 source with trust `official`)
- → `updating` (new reports)
- → `resolving` (an item's status is `resolved`)
- → `closed` (lifetime after `resolving`)
- or `expired` (lifetime after the last report)

**Lifetimes after the last report**, unless the item's `expires_hint` says otherwise:

| Category | Lifetime |
|---|---|
| incident | 3 h |
| traffic | 90 min |
| utilities | until stated end, else 12 h |
| notice | until stated end, else 3 days |
| weather | 6 h |
| infrastructure | 3 days |
| community | 24 h |
| other | 24 h |

**Counts:** independent sources = distinct sources among canonical items; spread =
linked duplicates.

**Source trust:** a source registry field (`official`, `outlet`, `community`,
`unknown`). It's the one addition to the ingestion spec's registry, and only the
pipeline reads it.

### Signals

- **Grid:** cells of 0.02°.
- **Heat:** the sum of mention weights from site, segment and area mentions of
  canonical items in the last 2 h, where weight = 1 / (that item's number of such
  mentions).
- **Hot:** heat ≥ 3, or heat ≥ 2 from ≥ 2 sources. At most 3 hot areas at once, and
  a cooling cycle after a cell drops below the threshold.
- **Writes back to ingestion** (the only module allowed to):
  - `source_state.hot_until` for sources linked to a hot cell. A source is linked when
    it produced items placed in that cell within 7 days.
  - `comment_requests` for items with `needs_location` and `comments_count ≥ 3`.

### Read model publisher

**Views** (versioned; the only interface the Go data-access server may read):
- `live_places`: places with live stories
- `live_stories`
- `city_feed`: live stories without a site or segment
- `hot_areas`

**Scrubbing before anything is published:**
- phone numbers, licence plates and emails are masked
- person-name spans from understanding are removed
- author labels are shown only for sources whose trust isn't `community`

Liveness and lifetimes are computed in the views, so Go never repeats the rules.

### Data (Postgres + PostGIS)

| Table | Contents |
|---|---|
| `item_states` | item version, stage state, attempts, last error, stage versions |
| `normalized_items` | normalizer output |
| `quality_verdicts` | gate result: score or reasons |
| `duplicate_links` | copy → canonical item |
| `understandings` | understand-task output per item version |
| `mentions` | item version, place id, role, excerpt, weight |
| `places` | id, kind (point / area), geometry, name, address |
| `aliases` | stored as rules of kind `alias` |
| `stories` | id, category, state, summary, first/last seen, expires at, counts |
| `story_items` | story ↔ item version |
| `rules` | rule records |
| `examples` | task, input reference, signature, output, decided_by, created at |
| `golden_items` | labelled items for validation |
| `rule_audits` | audit samples and their outcomes |
| `source_metrics_daily` | per-source quality and contribution rollups |
| `admin_units` | old ↔ new administrative names |
| `places_cache` | cached Places responses |

### Commands

Workers run in the `pipeline` container. Every command below runs through the `ops`
container (`docs/specs/containers.md`).

| Command | Does |
|---|---|
| `pipeline work [--stage S]` | run stage workers |
| `pipeline replay --stage S --source X --since D` | reset items in a range to a stage's input state |
| `pipeline review` | show the human review queue and record answers |
| `pipeline rules list / show / approve / reject / retire` | manage rules |
| `pipeline golden add / run` | maintain and run the golden set |
| `pipeline metrics` | decisions by rules vs fallback, quarantine reasons, per-source figures, time to map |

## Testing Decisions

- **A good test feeds a module through its interface and checks what a caller can
  see:** published views, stored states, rule states, decisions. It never checks
  internal calls. Expected values come from hand-checked real samples (the 2026-11
  page and RSS reviews, the Places results recorded in testing), not from re-computing
  them the way the code does.
- **Seams under test** (to confirm with the user before coding):
  1. **Pipeline (main seam):**
     - Inbox rows go in; the published views come out, along with item states and
       quarantine reasons.
     - It runs on a real Postgres with PostGIS in the test stack, using a scripted fallback
       adapter (fixed answers per item) and a fake Places adapter (recorded candidates).
     - Covers normalization, quality verdicts, duplicate linking, rule routing, alias
       reuse, not-in-city rejection, story grouping and lifecycle, corroboration,
       heat and `hot_until`, comment requests, and scrubbing.
  2. **Decision engine:**
     - `decide` runs over a stream of items with the scripted fallback, a fake rule
       writer and a fake clock.
     - Covers routing by specificity and precision, the learning trigger (5
       agreeing examples), golden-set rejection, shadow agreement, approval, audit
       sampling, demotion below 90%, and scope widening.
  3. **Normalizer and quality gate tables:** labelled sentence tables (teencode,
     abbreviations, old/new administrative names, the ads seen in the 2026-11-03
     Facebook test) in, fields and verdicts out. They're kept separate because the
     case lists are long and change often.
- **Prior art:** the prototype's tests (extraction parsing; the event pipeline with
  a fake geocoder; GeoJSON export) use the same style of real-looking inputs and
  asserted outputs only. All tests run in the containerized test stack with its
  throwaway database (`docs/specs/containers.md`).

## Out of Scope

- Ingestion (scrapers, jobs, inbox writing): see `docs/specs/ingestion.md`.
- Choosing the LLM provider, model and prompts. The LLM adapter is specified as a
  slot in the fallback chain; human review fills it for now.
- The ML scorer (a later adapter in the fallback chain).
- The Go data-access server's internals and endpoints, the map and the mobile app.
- Ward and district boundary polygons (areas are circles for now), and road routing
  for segments (straight lines for now).
- Automatic rule promotion without human approval (allowed only after around a
  month of precision data, in a later change).

## Further Notes

- **Why rules are data:** LLM-proposed rules are interpreted, never executed. That
  keeps a wrong or malicious-looking rule unable to do anything beyond producing a
  wrong decision, and the shadow phase, audits and demotion catch those.
- **Why story grouping isn't learned as rules:** one bad generated merge rule could
  merge unrelated stories city-wide. Grouping stays a fixed algorithm; only uncertain
  pairs are judged, and those judgements are remembered.
- **Expected effect:** the useful sources are highly templated (outage schedules,
  radio traffic reports, police bulletins), and place names repeat. So rule and alias
  coverage should grow fast, and fallback calls should fall. `pipeline metrics`
  measures this per task.
- **Open data needs:**
  - the official 2025 list of HCMC ward and district changes, for the
    administrative-unit table
  - an initial golden set of a few hundred items from reviews
  - a way to detect private person names for scrubbing (from the understand task's
    output for now)
- **Personal data:** scrubbing happens in the publisher so every client gets the same
  protection. Raw text stays in the inbox for 30 days only (ingestion spec).
