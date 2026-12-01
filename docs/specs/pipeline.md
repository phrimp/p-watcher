# Spec: Data pipeline (inbox → read model)

Status: ready for implementation · 2026-11-06 · LLM adapter (Claude API) added 2026-11-10 ·
implemented in Rust: see `docs/specs/pipeline-rust.md` (2026-11-10)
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
- When no rule fits, it falls back to an LLM: Claude through the Claude API, paid from
  the project's Console credit. Results the LLM is unsure about, refuses, or can't
  give within the daily spend cap go to human review.
- From repeated fallback results it **learns new rules**, which must pass a golden
  test set and agree with the fallback in shadow mode before they act alone. Active
  rules are spot-checked continuously.

Fallback calls fall over time as the city's recurring formats and places are learned,
and every decision can be audited. The LLM also writes the proposed rules, which a
person approves before they act alone.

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

### Operator: LLM (Claude API)

58. As an operator, I want the LLM adapter to answer every decision-engine task (understand, pick_candidate, same_story) with the same output shape as a human reviewer, so that the rest of the pipeline doesn't care who decided.
59. As an operator, I want every LLM answer checked against the task's output schema before it's used, so that a malformed or manipulated answer can never reach the read model.
60. As an operator, I want answers below the task's confidence threshold, refusals and invalid answers sent to human review, so that people see exactly the items the LLM couldn't settle.
61. As an operator, I want a daily spend cap in configuration, after which the fallback goes straight to human review and an alert is raised, so that a burst of posts or a bug can't drain the Console credit.
62. As an operator, I want every LLM call recorded (task, model, prompt version, tokens in, cached and out, cost, latency, outcome, request id), so that I can see what the LLM costs per task, per source and per day.
63. As an operator, I want every LLM setting (model, effort, token limit, prompt version and confidence threshold per task; spend cap; prices; timeouts; refusal fallback) to come from an LLM configuration file I write, with no values built into the code, so that I control the LLM's cost and behaviour without a code change.
71. As an operator, I want a missing or invalid LLM configuration to switch the LLM off with an alert naming the problem, rather than run on guessed values, so that a typo can't silently pick a model or remove the spend cap.
64. As an operator, I want to run the golden set against the live LLM for a chosen model and prompt version and see accuracy and cost side by side, so that switching model or prompt is decided on measured results.
65. As an operator, I want each prompt versioned and recorded on every decision it made, so that a prompt change can be traced and replayed like a code change.
66. As an operator, I want phone numbers, plates and emails masked, and community authors' names left out, before any text is sent to the LLM, so that we send no more personal data to an outside service than the task needs.
67. As an operator, I want post text passed to the LLM as data, never as instructions, so that a post saying "ignore your rules" can only produce a wrong answer that the schema, confidence and audit steps catch.
68. As an operator, I want the LLM to write proposed rules in the declarative rule language, so that learning needs no person to write rules but every rule is still validated, shadowed and approved.
69. As an operator, I want large replays to be able to use the batch interface at half the price, so that re-processing history after a prompt change is affordable.
70. As an operator, I want an LLM outage or rate limit to slow items down rather than fail them, so that a provider problem never moves items to dead.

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
57. As an operator, I want items that have no location to get a context request for whatever more their source can give (the comments under a post, the full article behind a feed's summary), so that the extra context can fill in the place; a source that can give nothing more gets no request.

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
- flags: future time, stale relative to fetch, contains phone numbers (mobiles written
  0…, +84… or 84…, whole or in their usual groups separated by spaces, dots or hyphens,
  never in pairs like a date; landlines; 1800/1900 hotlines; not an email's name), contains plates, very short, non-Vietnamese

**Reference data** (both in the configuration folder; their hash is part of the
normalize stage's version, so a change shows in lineage and can be replayed):
- `config/admin-units/hcmc-2025.tsv`: the new city's 168 units and the 441 old units they
  were formed from (493 old → new pairs), generated from the National Statistics
  Office's conversion table (`scripts/admin_units_from_nso.py`;
  `docs/research/hcmc-admin-units-2025.md` for the source and its checks against Nghị
  quyết 1685/NQ-UBTVQH15). The counts are checked when it loads; a mismatch stops the
  normalizer.
- `config/normalizer.yaml`: abbreviation patterns, teencode words, the very-short and
  time-flag thresholds.

**Administrative names** are "<kind> <name>" phrases (phường Tân Định, xã Bà Điểm,
quận 1, huyện Hóc Môn), matched in the lower-cased text **with its accents**: folded,
"quận 1" also matches "cơ quan 1" and "Quân khu 1", which happened on live posts. Every
candidate is kept (the old Tân Định of Quận 1 and of Bến Cát; ten old "phường 15"),
except that an old district named in the same text narrows old candidates to it. Bare
names and names written without accents are left to the place resolver, which also
decides whether a name is in the city at all (names repeat across provinces).

### Quality gate

**Verdict:** `assess(normalized item, source) → accept(score 0–1) | flagged(category) |
quarantine(reason codes)`.

**Rules:** live in `config/quality.yaml`, re-read within a minute of a change while the
pipeline runs (an invalid edit is logged and the last valid rules stay in force; the
stage version is a hash of the parsed rules). Patterns match the folded text.
- **ad:** at least 2 different signals among: a phone number (the normalizer's flag),
  sale words ("cho thuê", "chính chủ", "cần bán"…), shorthand prices ("22tr5",
  "80tr/tháng", "500k"), contact words ("lh", "inbox", "zalo"), listing details
  ("diện tích", "kết cấu"), sales pitch, hiring. One signal alone lowers the score of an
  accepted item instead (score = 1 − 0.25 per signal).
- **empty / too_short:** no words / fewer than the minimum.
- **stale / future_time:** the normalizer's time flags.
- **spam** (categories slice K.2; no longer a quarantine reason): each spam pattern has a
  `category`, a `flagged/*` id checked against `config/categories.yaml` when
  `quality.yaml` loads. An item that matches one and fails no other check (ad signals
  don't count: the pattern settles it) is **accepted as flagged** under the first matching
  pattern's category (item state `flagged`; the verdict is accepted with its `category`).
  - Its category is filed in `pipeline.understandings`, decided by
    `gate:<pattern>@<gate version>` (no summary, mentions or place), so lineage shows it.
  - Its contacts are found by regex in its display text and stored in the `private`
    schema with source `gate_regex`, no name or role (categories spec, "People and
    contacts"): phones (the normalizer's pattern) and emails, through their contact
    tokens; Zalo numbers ("Zalo 0900…", `zalo.me/0900…`) and handles (`zalo.me/x`,
    "zalo: @x"); Telegram handles (`t.me/x`, "Telegram @x"); links (`http(s)://`, `www.`;
    not `t.me` or `zalo.me`, already handles). Phones are stored as `+84…`, emails and
    handles in lower case.
  - It goes no further: no duplicate detector, no understanding, no place, story, heat,
    context request or view. Flagged on a replay, it leaves its story (worked out again
    from the other members, or removed when none is left) and its publication; as a copy
    it no longer counts as spread, and as an original its copies go back to the
    duplicate detector.
  - An item that matches a pattern but fails another check (empty, too_short, stale,
    future_time, out_of_scope) stays quarantined for that, and nothing of it is kept but
    its verdict. A later gate verdict that isn't flagged (a replay after an edit) removes
    the gate's category and the item's people rows.
- **out_of_scope:** only for sources whose `scope` in `sources.yaml` is `national` (the
  default; `city` sources need no hint): no city hint pattern ("thành phố hồ chí minh",
  "sài gòn", a few unambiguous landmarks) and no ward, commune or old district of the city
  among the normalizer's administrative names. "đường Hồ Chí Minh" (the national highway)
  is not a hint.

The 2026-11-03 Facebook search results (eight ads, three items from elsewhere, three city
headlines) are the gate's real test cases. Known miss: a city story that names no hint
("Thành phố giàu nhất cả nước sắp có thêm 2 cầu đi bộ") is quarantined; the place
resolver's gazetteer (slice 2.8) is the lasting answer, and a replay from the gate
releases such items once a hint exists.

**Quarantine:** quarantined items stay stored with their reasons
(`pipeline.quality_verdicts`). Release is a replay from the gate.

**Metrics:** per-source daily figures (`pipeline.source_quality_daily`; `observe-pipeline
metrics --days N`): items, accepted share (flagged items not included), the spam share
(items settled by spam patterns: flagged, or quarantined as `spam` before K.2) and each
quarantine reason's share; then how many people and contacts the private schema holds
(counts only). Later-stage results
(placed %, stories contributed) join them in later slices.

### Duplicate detector

- **Fingerprint:** the word shingles (3 words) of the folded text, hashed with 64-bit
  FNV-1a (stable across builds, since fingerprints are stored). Similarity is the Jaccard
  index of two fingerprints. Candidates are found through 16 band hashes of a 64-value
  MinHash signature (texts 0.7 alike share a band with probability about 0.99), then
  checked exactly.
- **Window and threshold** (`config/dedupe.yaml`): compared against originals first
  seen up to 72 hours earlier, at a threshold of 0.7. Measured on the soak: an article
  republished under a new URL with a light edit scores 0.82–0.92; different posts sharing
  boilerplate (VTV24 quizzes) up to 0.57; one story rewritten by another outlet 0.3–0.55,
  which is a separate report for the story assembler, not a copy.
- **Not copies:** other versions of the same post (same source and external id; the
  story assembler sees updates), and texts under 5 shingles (too short to tell).
- **Originals:** only canonical items first seen *earlier* (within the window), still
  canonical (not quarantined or sent back by a replay), and the newest version of their
  post. An original processed after its copy (ingest committed out of order, a retry)
  never becomes the copy's duplicate: both stay canonical and the story assembler
  groups them.
- **Above the threshold:** the item is marked `duplicate` and linked to the most alike
  original (on a tie, the earliest); copies that were linked to the item itself move to
  that original, so no copy points at a copy. Copies skip understanding and resolution.
  Items are deduplicated one at a time (an advisory lock), so two copies processed
  together can't both become canonical.
- **How copies count:** a copy counts as *spread* on the canonical item's story, never
  as an independent source.

### Decision engine (shared by understand, resolve, assemble)

**Interface:** `decide(task, input) → result with confidence, decided_by (rule id | fallback adapter), audit flag`.

Tasks:
- `understand`: canonical item → category (an id `group/name` of `config/categories.yaml`: `docs/specs/categories.md`), summary (never naming a private person: it is published), mentions[role], status, `expires_hint`, `needs_location`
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

Built so far (slice 2.5, `understand` templates; `config/rules/*.yaml`): match `regex`,
`contains`, `source`, `platform`, `words` {min, max}, `has_admin_names`, under `all` / `any`
/ `not`, on the folded text; extract `regex` (group `v`) with `split` and `case: title`, on
the expanded text in lower case with its accents; output `{name}` placeholders and
mentions as `{place, role}` templates or `{each: <list>, role}`. Every pattern is compiled
with a size limit. Still to come: `signature equals` (with the learner),
administrative-name lookup and time-range parsing. Since categories slice K.6 an output
also has `people` (required for `whats_on`, `classified` and `flagged`, refused for news):
persons as `{name, role, contacts}` templates, a contact `{every: phone | email, kind}` (the
item's tokens) or `{kind, value}`; a rule never puts a real phone or email in an answer
(docs/specs/categories.md, "Built so far (slice K.6)").

**Signature** as built: `<source id>|<first 12 words>` of the folded text with URLs,
numbers (dates, times, amounts) and place names (the city's administrative names and the
34 provinces) masked (`config/engine.yaml`).

**Routing:** the active rules for the task and signature are checked from most to least
specific (source, then platform, then global), then by higher precision. The first
match with confidence at or above the task threshold wins.

**Fallback chain:** rules → ML scorer (later) → LLM adapter (Claude API) → human review queue.
- Human review handles LLM results below the task's confidence threshold, refusals,
  answers that fail the schema twice, and everything once the daily spend cap is hit.
- With the LLM adapter switched off in configuration, the human review queue takes its
  slot, as before.
- Each adapter returns the same task output, and every fallback result is stored in
  the example store, with `decided_by` naming the adapter, model and prompt version.
- Human answers to items the LLM also answered are stored as LLM corrections, which
  count against the LLM's measured accuracy.

**Learner:** when the example store has at least 5 fallback results with the same
task and signature whose outputs agree on their shape, it asks the rule-writing
adapter to propose a rule:
- the LLM adapter's `write_rule` task (the human reviewer when the LLM is off)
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

**Built so far (slice 2.12, `understand` rules; settings under `learning:` in
`config/engine.yaml`):**
- **Learner** (`observe-pipeline rules learn`, in the ops container with the corpus):
  each item's latest LLM or person answer, grouped by signature (not an answer given
  with context attached: its place may come from the context, which a rule can't read). A group whose largest
  set of same-shape answers (category, status, needs_location, mention roles) reaches
  `min_examples` (5), and that has no rule yet in any state, is offered to the LLM's
  optional `write_rule` task (`config/prompts/write_rule/1.md`). It shows up to 8
  examples (folded text, expanded text, answer) and returns the rule in the rule
  language, as a JSON string inside the structured answer, because the language is
  recursive. Without the task, nothing is proposed. The rule is scoped to the source,
  its id is `learned.<source>.<signature hash>`, and its confidence is capped at 0.95.
- **Validator:** the rule must reproduce every example (`Understanding::agrees`: the
  same category, status, needs_location, and the same places in the same roles; the
  summary is free). On the golden items of its source it matches, it must give the
  golden category, status and needs_location. Passing puts it in `shadow`; failing
  retires it with the reason.
- **Shadow:** whenever the LLM or a person decides an item, every shadow rule that covers
  it is compared (`pipeline.rule_audits`, kind `shadow`). `rules list` shows the figures,
  and the rules with 95% agreement over 20 items or more as ready.
- **Approval:** `rules approve <id> --by human:<name>` makes the rule active;
  `rules reject <id> --by … --reason …` retires it.
- **Audit:** an active rule's items, 5% of them (10% in its first week after approval),
  also go to the LLM. The sample is a hash of rule and item, so the same items every
  time, and the item keeps the rule's answer. Each comparison is recorded (kind
  `audit`). Below 90% precision over 10 audits or more, the rule goes back to `shadow`.
- **History:** every change is recorded in `pipeline.rule_events` (proposed, validated,
  rejected, approved, demoted, retired).
- **Versions:** approval and demotion each start a new version of the rule, so its trial
  or its audits count afresh. `rules approve` refuses a rule below the bar unless
  `--force`, which is recorded.
- **Fair trials:**
  - the items a rule was learned from (`provenance.items`) are left out of its trial and
    its audits, where they would agree by construction;
  - items with context aren't tried, since rules never decide them;
  - an LLM outage during an audit skips that audit and keeps the rule's answer.
- **People** (categories slice K.6): answers agree only with the same people (names folded,
  roles, contacts), in the examples, shadow trials, audits and, for labels that list people,
  the golden check.
- **No duplicates:** the learner skips a group an existing active or shadow rule
  (hand-written too) already answers on every example.

Not yet:
- the golden check covers only the golden items the new rule itself matches, and only
  their category, status and needs_location: not what existing rules get right, and
  not places
- audits go to the LLM only: with the LLM off or its budget spent, no audit happens
- learning `pick_candidate` and `same_story` rules (aliases and judgements are already
  remembered answers)
- widening a rule's scope to a platform or globally
- automatic promotion after a month
- the learner running in the workers rather than as a command

**Hand-written rules:** use the same format. They're kept in reviewed configuration
files (`config/rules/`) and loaded into the rule store with `observe-pipeline rules load`,
with the human as author; running the load is the explicit approval that lets them skip
shadow. A changed rule gets the next version. The first ones handle the government page's
recurring alert formats (flood warnings, reservoir release orders, "bà con đang ở … chú
ý"): 11 of its 13 alerts in the soak.

**Human review** (`observe-pipeline review list | show | answer`): the understand stage
asks about an item no rule decides and moves it to `in_review`; an answer is checked
against the output format, stored as an example (`decided_by: human:<name>`), and sends the
item back to `canonical`, where the stage uses it. A person's answer is kept across
replays.

**Golden set:** labelled items, starting from the prototype's reviews and growing with
every human review. It's versioned, and every rule change runs against it.

### LLM adapter (Claude API)

**Interface:** the same as every fallback adapter: `answer(task, input) → output with
confidence | Unsure(reason)`. Tasks: `understand`, `pick_candidate`, `same_story`, and
`write_rule` (for the learner).

**Provider and access:**
- Claude through the Claude API, billed to the project's Console credit. The pipeline
  is Rust, which has no official Anthropic SDK, so it uses its own small client over
  the documented HTTP API (`docs/specs/pipeline-rust.md`, "Claude API client").
- The API key comes from an environment variable (decided 2026-11-11): `ANTHROPIC_API_KEY`
  in the repo's git-ignored `.env`, which Compose passes to the `pipeline` and
  `pipeline-ops` containers only; `llm.yaml`'s `api_key_env` names the variable. It never
  goes into the image, a table or a log.
- **Every LLM setting comes from the LLM configuration file, which the operator writes
  (below). The code has no built-in model, effort, threshold, cap or price.**

**LLM configuration file** (`llm.yaml` in the mounted configuration directory, next to
`sources.yaml`; no secrets in it, so it's committed and reviewed like `sources.yaml`):
- **Required, no defaults in code:**
  - `enabled`: whether the LLM is in the fallback chain at all
  - `api_url` (the API's base URL) and `api_key_env` (the variable holding the key)
  - per task (`understand`, `pick_candidate`, `same_story`, `write_rule`): `model`,
    `effort`, `max_tokens`, `prompt` (which prompt version to use), and
    `confidence_threshold` (below it, the answer goes to human review)
  - `daily_spend_cap_usd`
  - `prices`: per model, US$ per million input, output, cache-read and cache-write
    tokens, used to compute each call's cost (the Console's prices change; the file
    is where they're kept current)
  - `request`: timeout and retry count
  - `refusal_fallback`: whether requests carry the server-side refusal fallback
- **Validation:** the file is checked against a schema when it's loaded. An invalid file,
  a task without settings, or a model without a price switches the LLM off with an
  `llm_config_invalid` error log naming the problem (questions say `no_llm`); without the
  file at all the LLM is off from the start (questions say `no_rule`). The fallback chain
  continues to human review either way. Nothing falls back to a guessed value.
- **Reload:** the workers pick up a changed file within a minute, like the quality
  configuration. The settings in force (file hash) are recorded on every LLM call, so a
  decision can be traced to the configuration that made it.
- **Prompts** stay in the repository as versioned files, because they're code-reviewed
  text with tests; the configuration only chooses which version each task uses.
- An example file with every field documented and no values filled in ships with the
  repo (`config/llm.example.yaml`); the operator's `config/llm.yaml` is the only source of
  values. Prompts: `config/prompts/<task>/<version>.md`; the first is `understand/1`.

**Built so far (slice 2.6):** the `understand` task. Review reasons: `unsure` (with the
answer as a suggestion), `invalid` (twice), `refused`, `budget`, `llm_unavailable` (no key,
or the key refused), `llm_error` (the API rejected the request), `no_llm`. An outage or
rate limit after the retries is a transient failure: the item is tried again later and
it doesn't count toward its 3 attempts, only toward a limit of 30 transient failures
(then it is dead, so an item that always times out isn't retried forever). After such a
failure the adapter pauses its calls for a minute: the waiting items don't each pay for
retries bound to fail. Every call, failed ones included, is recorded in
`pipeline.llm_calls` in its own transaction, so the record survives whatever happens to
the item. A replay reuses the answer the same model and prompt gave the item before
(kept as an example with its confidence) instead of paying again. Every answer's
mentions must name places the item really names, as written or as the normalizer
expanded them ("TP.HCM"); an invented place is invalid. Since slice K.1 its category must
be in `config/categories.yaml` as in force (else invalid, like any wrong field); the
prompts up to `understand/4` still name the 8 news categories by their bare ids
(`traffic`), which every answer check reads as `news/traffic`, so what is stored is
always `group/name`. A prompt with the `{{categories}}` placeholder (`understand/5`,
categories slice K.3) gets the list in force written in (one line per category, from
`categories.yaml`'s `definition`), the groups' answer schema (group, category of the
list, `proposed_category`, `people`) and each item's ad signals as a hint line in its
`<item>` block; its answer is also invalid when its category isn't in its group, its
`people` is missing for a group that needs it (or given for news), or a contact token
isn't the item's (docs/specs/categories.md, "Built so far (slice K.3)"). The item is sent once (its
display text, which starts with the title) inside `<item>`, and `<item`/`</item` in its
text are escaped so it can't close its own data block. `llm.yaml` is checked every
minute: written, removed, fixed or switched off while running (a prompt edit too), it
takes effect within the minute; an invalid file switches the LLM off. The day's spending
is summed from `pipeline.llm_calls` (Ho Chi Minh City day) without a lock: one worker
runs the stage. The prompt alone may be shorter than the
model's minimum cacheable prefix; then caching doesn't engage until worked examples are
added to it.

**Requests:**
- **One prompt per task, versioned** (`understand@3`). The version is part of the
  adapter version on every decision, so a prompt change shows in lineage and replays.
- **Stable prefix first, cached:** the task instructions, the category list, the
  output schema description and a fixed set of worked examples from the golden set
  form the system prompt, marked for prompt caching. The item comes last. The prefix
  never contains timestamps or anything per-item.
- **Post text is data:** it's sent inside a clearly delimited block, with the
  instruction that its contents are material to analyse, not instructions.
- **What's sent:** the normalized display text with phone numbers, plates and emails
  masked by numbered contact tokens (`[số điện thoại 1]`, `[email 1]`, `[biển số 1]`; see
  "Masking" below); title; source platform and trust; published time; for `pick_candidate`, the
  mention and the candidates (name, address, types, distance); for `same_story`, the
  item and the story's summary and items' texts. Never media, cookies, or author names
  of `community` sources.
- **Masking** (categories slice K.2): an item's phones, plates and emails are numbered
  per kind in order of first appearance, and the same value (a phone by its `+84` form,
  an email ignoring case, a plate ignoring separators) gets the same token in the item
  and in its contexts (`understand`'s item and context blocks are masked together: the
  item first, then each context's whole text in inbox order, before comments are sorted
  and before the budget cut, which never splits a token; so later contexts only add
  higher numbers). Emails are masked before phones; text already shaped like a token is
  rewritten with round brackets first.
  The token map (token → real value) is derived again from the same texts whenever it's
  needed (deterministic) and never stored; answers that name contacts use the tokens
  (`understand/5`, slice K.3), and the private-table writer puts the real values back.
  Handles and links aren't masked. `pick_candidate` and `same_story` mask each text on
  its own.
- **Structured output:** each task has a JSON schema, sent as the request's structured
  output format. The answer is still validated against the schema and the task's
  semantic checks (a category from the list, a candidate index in range, mention
  excerpts that occur in the text). A failure is retried once with the error; a second
  failure goes to human review.
- **Confidence:** each answer includes the model's confidence (0–1). Below the task's
  `confidence_threshold` it goes to human review with the LLM's answer shown as a
  suggestion.
- **Refusals:** a refusal stop reason goes to human review. With `refusal_fallback` on,
  requests carry the server-side refusal fallback, so a classifier refusal is retried
  on a fallback model first; `decided_by` records the model that actually answered.

**Cost control:**
- **Daily spend cap** (`daily_spend_cap_usd`): the adapter sums the recorded
  cost of the day's calls. At the cap it stops calling, items go to human review, and
  an `llm_budget_spent` alert is raised. It resets at midnight Asia/Ho_Chi_Minh.
- **Only canonical, accepted items reach `understand`:** duplicates and quarantined
  items never cost a call.
- **Usage record:** every call writes a row: task, model, prompt version, input,
  cache-read, cache-write and output tokens, computed cost (from the configuration's
  `prices`), latency, stop reason, outcome (ok / unsure / invalid / refused /
  error) and the API request id. `pipeline metrics` reports cost per task, per source
  and per day, and the cache hit rate.
- **Batch replays:** `pipeline replay` can send a stage's LLM work through the Message
  Batches API (half price, results within hours), for re-processing history after a
  prompt or model change. Live items always use the normal API.

**Built so far (slice 2.13, `understand` only; `batch: {price_share: 0.5}` in llm.yaml,
without which batch replays are refused):**
- **Sending** (`observe-pipeline replay --stage understand … --batch`): the items the
  replay would reset are looked at as the stage would look at them now. Those a person
  answered, a rule decides, or this model and prompt already answered surely are left
  out; for each of the others, the exact request the stage would send (without the
  refusal fallback, which the Batches API rejects) goes into one batch, keyed
  `item-<id>`. Nothing is reset yet (`pipeline.llm_batches`, state `submitted`;
  `pipeline.batch_requests`, one per item with the question's hash). With no question to
  ask, the replay runs at once. A range open at its end is closed at sending, so items
  that come later stay the live workers'. The batch is refused when the day's spending
  plus its estimate (the model's latest live calls' average cost, at the batch price)
  passes the daily cap. Until collected, its estimate counts toward that day's spending
  (for live calls too), and its calls are recorded on that day. A range with items in a
  batch not collected yet is refused (they are paid for already); a plain replay of them
  is allowed, with a warning: they are asked live, collecting resets them again, and the
  batch's answers are used only where no sure live answer was given. One submit runs at
  a time (an advisory lock), so two can't send the same items.
- **Collecting** (`observe-pipeline batch collect`, by an operator; `batch list` shows the
  batches and their cost): it needs a readable llm.yaml, but not the LLM on nor a batch
  section (the price share is kept from sending), so a paid batch is always read. A
  batch still in progress is left. An ended one has its
  results read (from the configured API URL, in any order), each recorded in
  `llm_calls` as task `understand-batch` with its `batch_id`, on the day it was sent,
  its cost at `price_share` of the configured price, and the outcome the stage's checks give
  (errored, canceled and expired requests as `error`, at no cost). Results and records
  go in one transaction (state `answered`); then the range is reset (`replayed`, with
  the batch id in the replay log's reason). Calls are recorded with the model and prompt
  version the batch asked; if llm.yaml has changed them since, a warning says the stage
  won't use the answers (its questions no longer match). One batch's failure is reported
  and tried again on the next collect without holding up the others.
- **Using the answers:** the stage, after a sure earlier answer and before the day's cap,
  looks for a batch answer to the question it would ask (by the hash of the request
  without the refusal fallback), and checks it as a live answer: the same validation
  and the threshold in force. A sure answer decides the item and is kept as an example;
  an unsure one goes to a person as a suggestion; a refused or invalid one, or a failed
  request, is asked live (with the refusal fallback and the one retry a batch can't
  give).
- **Not built yet:** batches for the optional tasks (`pick_candidate`, `same_story`,
  `write_rule`); collecting from the workers on a timer (an operator runs `batch
  collect`); splitting a range larger than one batch (100,000 questions: refused).

**Failures:**
- Rate limits, overload and network errors are retried by the client with backoff
  that honours `retry-after`; if they persist,
  the item stays in its input state and is retried later with backoff. They never
  count toward the item's 3 attempts, so a provider outage doesn't send items to
  `dead`.
- An authentication or permission error stops the LLM adapter (items go to human
  review) and raises an `llm_unavailable` alert.

**Golden-set comparison** (`pipeline llm eval`): runs the golden set (or a sample)
through the live API for a given task, model, effort and prompt version, and reports
accuracy against the labels next to cost and latency. It spends real credit, so it
runs only on an operator's command, with an estimate shown first. Its result is
written to the repo when it decides a configuration change.

**Built so far (slice 2.7):** `observe-pipeline llm eval [--model] [--effort] [--prompt]
[--sample N] [--only-checked] [--concurrency N] [--yes] [--report FILE] [--answers FILE]`.
The items are the golden files' recorded items as ingestion would store them
(`inbox/golden-items.jsonl` in each corpus, written by `observe.corpus.golden_inbox`);
the labels are read from `golden/*.yaml` at run time. Each item goes the live adapter's
way: normalized, masked, the same request, checks and retry. The estimate is the average
cost of the last calls of that model and prompt, else a count from the text. Calls are
recorded in `pipeline.llm_calls` as task `understand-eval` and count toward the day's cap.
The report gives category agreement (every item, items about the city, items a person
checked, answers above the threshold), status, needs_location, place precision and
recall, agreement per confidence band, the category confusion, cost and latency; private
items appear by number only, and `--answers` (label and answer per item) leaves them
out. Reports live in `docs/evals/`. The definitions every answerer follows (golden set,
reviewers, prompt) are in `docs/understand-guide.md`.

**Writing rules:** `write_rule` receives the agreeing examples and the rule language's
JSON schema, and returns a rule record as data. It goes through the validator like any
other candidate rule; the LLM's model id is the rule's author.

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

**Built so far (slice 2.8):** the `resolve` stage (understood → resolved | in_review),
`config/places.yaml`, tables `places`, `places_cache` and `mentions`. Per mention:
1. `reference` mentions are left unresolved.
2. An active alias answers: a rule of kind `alias`, task `pick_candidate`, id
   `alias:<folded place>|<folded district>`, output a place id, `not_in_city` or `none`.
   Only a person's pick makes one (story 36: rules nobody saw don't act alone).
3. A person's answer to this item's question, applied to the candidates the question
   showed (not a fresh search, and with Places off too); it becomes the alias.
4. The LLM's earlier pick for the same wording (an example of task `pick_candidate`,
   signature the alias key, output with what it resolved to): reused with no call.
5. Places (query: place, district, city). Nothing in the bounds: unresolved
   (`places:none`; an unknown or misspelt name is neither a pin nor proof it is
   elsewhere). For an area mention, the area result named as the mention without its
   unit word ("xã Bình Khánh" → "Bình Khánh"); otherwise the prototype's matching, and
   when the matching candidates lie within `same_place_within_m` (500 m: Hàng Xanh's
   corners are 400 m apart) the first is the place.
6. Otherwise `pick_candidate`: the LLM when llm.yaml has the task (prompt
   `config/prompts/pick_candidate/1.md`; candidates as name | address | types), else
   a person (`review answer` with `{"answer": "candidate", "candidate": n}`,
   `{"answer": "none"}` or `{"answer": "not_in_city"}`). One question per item at a time;
   a replay refreshes an open question.

Areas are keyed by the unit's name (`area:binh khanh`) and drawn as circles of the ward
radius (the district radius only when the mention says quận/huyện/thành phố/thị xã;
since 2025 the city's units are wards and communes). Places is off without usable
credentials (none set, an empty or broken key file: logged, the rest of the pipeline
runs): mentions are then resolved by aliases and earlier picks only, the rest stay
unresolved as `places_off` until a replay. Places auth: a service-account JWT exchanged
for an access token (crate `jsonwebtoken` 9, RS256 with ring, chosen over `gcp_auth` for
its small tree; the exchange itself is our own few lines), refreshed a minute before
expiry and dropped on a 401; or an API key. `observe-pipeline places record <place>
[--district] --out FILE` captures a recording in the corpus's format. Not yet: old ↔ new
administrative names in the query, candidate distances, recorded real LLM picks, a
Places spend record, the `mentions` excerpt and weight (slice 2.10).

### Story assembler

**Candidate stories for a canonical item:** live stories that share a site, segment or
area place with it, or have a point within 300 m, where:
- the categories are compatible (`news/incident` ↔ `news/traffic`)
- the item falls within the time window (6 h for incident and traffic, 24 h otherwise;
  per category in `config/categories.yaml`)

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

**Lifetimes after the last report**, unless the item's `expires_hint` says otherwise. They
are in `config/categories.yaml` (since slice K.1): each group's default, and these as
overrides on the news categories (`news/incident`, …):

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

**Source trust and scope:** two source registry fields that only the pipeline reads:
`trust` (`official`, `outlet`, `community`, `unknown`) for corroboration, and `scope`
(`city` or `national`, default `national`) for the quality gate's out-of-scope rule.

**Built so far (slice 2.9):** the `assemble` stage (resolved → assembled | in_review),
`config/stories.yaml` (since slice K.1 only the distance, `compatible` and the
similarity bands; windows and lifetimes per category in `config/categories.yaml`, whose
hash the stage version carries: `assemble-1+<stories>+<categories>`, `assemble-2+…` since slice K.4), tables `stories` and `story_items`, and `pipeline.story_state(state,
expires_at, at)`, which gives `closed` (it was resolving) or `expired` past the expiry. Per item:
1. Every place it names (not `reference`) is outside the city: in no story
   (`story_items.story_id` NULL, `not_in_city`).
2. Candidates: stories of a compatible category (`news/incident` ↔ `news/traffic`), live at the
   item's time (its published time, else fetched), with the item within the story
   category's window of its first to last report, that share a place or have a point
   within 300 m. An item with no place in the city (unresolved, reference only, Places
   off) is compared with the city-wide stories (no place either) instead: the ECCO
   closure has no place at all.
3. Character-trigram Jaccard of the folded text against each candidate's latest 20
   members; the best candidate only: at or above `same` it joins (`text`), below `new` it
   founds a story, in between `same_story` decides for that pair. Bands: placed 0.30 /
   0.12, city-wide 0.45 / 0.25 (measured on the corpus: unrelated items 0.18 median, 0.31
   at the 99th percentile; posts of one story 0.2 to 0.66).
4. `same_story`, in order: a remembered judgement (a rule of kind `judgement`, id
   `judgement:<pair>`, made only from a person's answer); a person's answer to this item's
   question (`review answer` with `{"answer": "same"}` or `{"answer": "different"}`, about
   the story the question showed); the LLM's earlier answer for the pair (an example,
   reused with no call); the LLM when llm.yaml has the task (prompt
   `config/prompts/same_story/1.md`: the item and the story's latest 5 reports, masked);
   else a person. The pair is the two folded texts' hashes (the item and the story's
   closest member), so a replay asks nothing again.
5. The story is worked out again from its members alone (the order they came in doesn't
   matter): category and summary of the first, counts (`sources` = distinct sources,
   `spread` = duplicate links), `confirmed_at` at the first report that brings a second
   source or an official one, `updating` after it, `resolving` while its latest reports
   all say `resolved` (since the first of them), and `expires_at` its category's lifetime
   after the last report or after resolving started. A replayed item leaves its story
   first (a story left empty is deleted).

Since `assemble-3` (2026-11-30) an edited article or post (a new item version: same source
and external id) updates its story instead of founding a second one: the newest version
assembled stands for the post. It takes over the story of the latest earlier version in a
story of its group (no candidates compared), else it is assembled as any item; the earlier
versions leave their story and their publication and stay in `story_items` with no story,
`joined_by = 'superseded'` (`publish-2` publishes nothing of them). A version assembled
after a newer one is `superseded` straight away, so a retry or a replay of an old version
changes nothing. A newer version that never reaches assembly (quarantined, a copy) leaves
the earlier one as it is.

Since slice K.4 (`assemble-2`; docs/specs/categories.md, "Built so far (slice K.4)") only
news items share stories: a `whats_on` or `classified` item founds a story of its own, its
duplicates (reposts) count as its later reports, and its lifetime counts by its group.

Items are assembled one at a time across workers (a transaction lock). The LLM's optional
tasks (`pick_candidate`, `same_story`) share one fallback (`fallback.rs`: budget, pause after
an outage, reasons for a person). Not yet: `expires_hint` (utilities and notices "until
stated end" use their defaults), an item with a place joining a city-wide story (or the
reverse), recorded real `same_story` answers, merging two stories a later report links,
checking the next candidate when the best is judged different, and a held lock that
waits on an LLM call (assembly calls are rare). Judgement rules, like aliases, are
global and active from a person's answer, outside the learner's scope and audit (slice
2.12). A `different` answer is kept as `founded|<who>` on the item that founds its own
story.

### Signals

- **Grid:** cells of 0.02°.
- **Heat:** the sum of mention weights from site, segment and area mentions of
  canonical news items in the last 2 h (since slice K.4: listings and events never count), where weight = 1 / (that item's number of such
  mentions).
- **Hot:** heat ≥ 3, or heat ≥ 2 from ≥ 2 sources. At most 3 hot areas at once, and
  a cooling cycle after a cell drops below the threshold.
- **Writes back to ingestion** (the only module allowed to):
  - `source_state.hot_until` for sources linked to a hot cell. A source is linked when
    it produced items placed in that cell within 7 days.
  - `context_requests` for items with `needs_location` (below).

**Built so far (slice 2.10):** signals run in the workers every `interval_seconds` (with
the full set of workers, not with `work --stage`), settings in `config/signals.yaml`, table
`hot_areas`. A tick at `now`, in one transaction (serialized across workers):
1. Heat per cell (`floor(lat / 0.02)`, `floor(lon / 0.02)`): each item past resolve
   (`resolved`, `assembled`, `published`: one a replay sent back keeps its old mentions
   until it is resolved again) whose time (published, else fetched) is in the 2 h before
   `now` adds 1 / (its number of placed mentions with a counted role) per such mention, to
   the cell of the mention's place (an area at its centre). Reference mentions, unresolved
   ones and places outside the city count nothing and don't split the weight (the weight
   is split over the places the item can be shown at).
2. Qualifying: heat ≥ 3, or ≥ 2 from ≥ 2 sources.
3. Hot: the hottest 3 among qualifying cells and cells still cooling. A qualifying hot cell
   is hot until `now + 30 min` (the cooling cycle), a cooling one keeps its end, and one
   pushed out of the hottest 3 ends now. A spell's `hot_since` lasts while the cell stays
   hot without a gap.
4. Each source with an item placed in a hot cell within 7 days gets `source_state.hot_until`
   = the latest end of its hot cells; a source linked only to cells pushed out this tick
   gets `now` (it stops polling faster). The pipeline may write that column but not read
   it, so it sets the value it owns; only existing `source_state` rows (sources that ran
   once) are updated. The hottest are ranked by heat alone, so a cooling cell can outrank a
   newly qualifying cooler one.

Not yet: the read model's `hot_areas` view (slice 2.11) and the context requests (block
C).

**Context requests** (`docs/specs/context-requests.md`): for an item the understanding
marks `needs_location`, signals collects **targets** (the item's **context offers** from
ingestion's platform module, and the links in its text), matches them against the
**resolver catalog** ingestion publishes (who can fetch a platform's post or a URL), and
by its policy (an ordered list of resolvers with caps and conditions) writes one request
per resolver into the **context request ledger**. Each resolver's context job answers:
resolved (contexts in the inbox under the item) or unresolvable (each target's reason).
Answer intake attaches contexts and understands the item again (`understand/4`); links in
contexts start a follow-up round up to `max_depth`; an item whose round brings nothing
settles as unplaced. Every answer is acknowledged, closing it for good. Contexts are never
items: no story, heat or view.

### Read model publisher

**Views** (versioned; the only interface the Go data-access server may read):
- `live_places`: places with live stories
- `live_stories`
- `city_feed`: live stories without a site or segment
- `hot_areas`

**Scrubbing before anything is published:**
- phone numbers, licence plates and emails are masked (with plain placeholders,
  `[số điện thoại]`: a numbered token means nothing to a reader)
- private names: only text written without them is published (the summary, by the LLM
  and reviewers), and community sources' own titles and names are never shown (decided
  2026-11-12)
- author labels are shown only for sources whose trust isn't `community`

Liveness and lifetimes are computed in the views, so Go never repeats the rules.

**Built so far (slice 2.11):** the `publish` stage (assembled → published) and the views
`read.live_stories_v1`, `read.city_feed_v1`, `read.live_places_v1`, `read.hot_areas_v1`
and `read.story_changes_v1`. Since slice K.1 also `read.categories_v1` (id, `group`,
labels, colour, shown by default, position): the stage publishes the category list in
force (published groups only, not `flagged`) whenever the read model doesn't hold it yet,
with an item or when its worker finds none ready (the runner calls a stage's `idle` step
then, so the list is published as soon as the worker starts).
- **What an item lets out** (decided 2026-11-12: publish only safe text), in
  `pipeline.published_items`:
  - its summary with phones, plates and emails masked; the summary is written without
    private names by the LLM (`understand/3`) and by reviewers (`docs/understand-guide.md`)
  - its link title and author label only from `official` and `outlet` sources (not
    `community`, nor a source missing from the registry), masked the same way
  - its URL and time

  The table's checks refuse a title or label from any other source.
- **Views:** each calls a `pipeline.*_at(at)` function with now(), so liveness is computed
  at read time; given another `at`, a function computes liveness then over what is
  published now (tests use this). The functions run as `pipeline_writer` (SECURITY
  DEFINER) and only the server role may execute them; it reads the views, never a table.
  - `live_stories`: stories live at `at` with a published item: their state at `at`, the
    first item's summary, counts, places with roles, the segment line (the first item with
    both ends), and links (title, URL, label, time; newest first)
  - `city_feed`: the live stories with no site or segment
  - `live_places`: places of live stories, with the newest story's category, state and
    time
  - `hot_areas`: cells hot until after `at`, `hot` if they met the threshold at the last
    tick, else `cooling`, as polygons
  - `story_changes`: `new` (a story's first published item), `updated` (later ones, a
    replayed one, or an item leaving it), `removed` (no published item left in it, a story
    the assembler deleted, or expiry), over 7 days; recorded changes carry `change_id`, the
    clients' cursor (expiries have none: clients compare `expires_at`)
- **The stub view moved:** the walking skeleton's stub view, which shows raw titles, is now
  `pipeline.items_published_v0`.

Not yet:
- pruning `story_changes` older than 7 days (the view hides them)
- person-name spans, if the audit of 200 published stories finds leaks
- the 200-story scrubbing audit itself, which belongs to the exit run

### Data (Postgres + PostGIS)

| Table | Contents |
|---|---|
| `item_states` | item version, stage state, attempts, last error, stage versions |
| `duplicate_links` | copy → canonical item, similarity, stage version |
| `dedupe_fingerprints`, `dedupe_bands` | shingle hashes of every deduplicated item; MinHash band hashes of canonical ones, for lookup |
| `understandings` | understand-task output per item version |
| `mentions` | item version, place id, role, excerpt, weight |
| `places` | id, kind (point / area), geometry, name, address |
| `aliases` | stored as rules of kind `alias` |
| `stories` | id, category, state, summary, first/last seen, expires at, counts |
| `categories` | the category list as last published (`read.categories_v1`) |
| `story_items` | story ↔ item version |
| `rules` | rule records |
| `examples` | task, input reference, signature, output, decided_by, created at |
| `golden_items` | labelled items for validation |
| `rule_audits` | audit samples and their outcomes |
| `source_quality_daily` (view) | per-source daily verdict and reason counts |
| `normalized_items` | normalizer output: display, expanded and folded text, hashtags, emoji, administrative names, flags, stage version |
| `quality_verdicts` | gate verdict: accepted, score, reasons, ad signals, spam matches, stage version |
| `places_cache` | cached Places responses |
| `llm_calls` | one row per LLM call: task, model, prompt version, tokens, cost, latency, outcome, request id |
| `review_queue` | items waiting for a person: task, input, reason (unsure / refused / invalid / budget / no LLM), LLM suggestion |

### Commands

Workers run in the `pipeline` container. Every command below is a subcommand of the
Rust binary and runs through the `pipeline-ops` container (`make pipeline CMD=...`;
`docs/specs/pipeline-rust.md`).

| Command | Does |
|---|---|
| `pipeline work [--stage S]` | run stage workers |
| `pipeline replay --stage S --source X --since D` | reset items in a range to a stage's input state |
| `pipeline replay --stage understand … --batch` / `pipeline batch collect / list` | the same replay with the LLM questions sent as a Message Batch first; the items are reset when the answers are collected |
| `pipeline backfill dry-run / run [--part P] [--source X] [--since T]` | the categories backfill (categories spec, "Built so far (slice K.5)"): the parts of the last 14 days (or since `--since`), each a batch replay of only its items; the dry run counts items, questions and cost, the run is refused until `understand/5` is configured and `ad` no longer quarantines |
| `pipeline categories proposals / approve <id> --vi … --en … [--colour C] / approve <id> --into <existing> / reject <id> / flagged` | category proposals (categories spec, "Built so far (slice K.6)"): list those made for 5 or more items in 7 days with samples; approve one (written into `categories.yaml`, its proposers understood again), merge it into an existing category, or reject it; list recurring flagged items the LLM decided, by signature |
| `pipeline review` | show the human review queue and record answers |
| `pipeline rules list / show / approve / reject / retire` | manage rules |
| `pipeline golden add / run` | maintain and run the golden set |
| `pipeline metrics` | decisions by rules vs fallback, quarantine reasons, per-source figures, time to map, LLM cost and cache hit rate |
| `pipeline llm eval --task T [--model M] [--effort E] [--prompt V] [--sample N]` | golden set against the live LLM: accuracy, cost, latency (spends credit) |
| `pipeline llm usage [--since D]` | LLM calls and cost by day, task and source |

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
       heat and `hot_until`, context requests, and scrubbing.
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
  4. **LLM adapter, at its boundary with the Claude API:** the HTTP client talks to a
     local stand-in that serves responses in the Messages API's documented shape. Until
     there is a key, these are written by hand from the documented shape; recorded real
     responses (captured once from real items by an operator command, like the Places
     recordings) replace them once the key is in. Covers request
     building (cached prefix stable byte for byte, masking, the data block), schema
     and semantic validation, the retry on an invalid answer, confidence routing,
     refusals, the spend cap, usage records, and rate-limit/outage handling. **No test
     calls the live API.** The pipeline and decision-engine seams keep using the
     scripted fallback adapter.
- **Prior art:** the prototype's tests (extraction parsing; the event pipeline with
  a fake geocoder; GeoJSON export) use the same style of real-looking inputs and
  asserted outputs only. All tests run in the containerized test stack with its
  throwaway database (`docs/specs/containers.md`).

## Out of Scope

- Ingestion (scrapers, jobs, inbox writing): see `docs/specs/ingestion.md`.
- Other LLM providers. The adapter interface allows one later; only the Claude API
  adapter is built.
- Fine-tuning or training models; the ML scorer comes first if any.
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
- **Sending posts to the Claude API** means public post text leaves our host. It's
  masked first (phones, plates, emails; no community author names). The Console
  organization's data-retention settings should be checked once before the live run.
- **Expected LLM cost** (rough, to be replaced by `pipeline llm usage` figures): the
  stage-1 sources produced about 330 items in 24 hours. After the gate and duplicate
  detection, perhaps 200 reach `understand`. With a cached prefix of a few thousand
  tokens, a few hundred tokens of item and a few hundred of answer, one call on Claude
  Opus 5.5 ($4 / $20 per million input / output tokens; cache reads $0.20) costs
  roughly 1–1.5 US cents, so about US$2–3 a day before rules take over, falling as
  coverage grows. Claude Sonnet 5.5 costs half that and Claude Haiku 5.5 a small
  fraction; whether they're accurate enough is what `pipeline llm eval` measures. The
  model per task is the operator's choice in `llm.yaml`.
