# Spec: Categories and groups (what an item is, and who sees it)

Status: ready for implementation · 2026-11-24 · from the design session of 2026-11-24
Terms: see `GLOSSARY.md`. Changes:
- `docs/specs/pipeline.md`: quality gate, understanding, story assembler, read model publisher
- `docs/understand-guide.md`: the understand answer
- `docs/specs/server-go.md` and `docs/specs/web.md`: category filters
Build order: `docs/specs/implementation-plan.md`, "Categories".

## Problem Statement

Most of what the sources bring in isn't news. The 2026-11-14 Threads evaluation
(`docs/research/threads-integration.md`) found that of 47 posts understood, 1 was in an
event category. The rest were rooms for rent, jobs, shops, a cat hotel, exhibitions,
meetups and a badminton game. Facebook search was 90% ads.

Today such an item meets one of two fates:
- it has 2 or more ad signals, and the quality gate quarantines it: the data is lost to
  users;
- it has 0–1 ad signals, passes the gate, and lands in `other` or `community`: mixed in
  with real news, where it gets in the way.

Residents can't ask for "rooms near me" or "what's on this weekend", and they can't hide
listings when they only want to know what's happening. The operator can't see which
sources bring news and which bring classifieds. Scams look like jobs to anyone who reads
them, and nothing records who posts them.

The category list is also fixed in code (the pipeline, the Go server, the web). When a
new kind of content appears, it goes to `other` until a developer changes three programs.

## Solution

Every item gets a **group** and a **category** in that group:

| Group | Covers | Behaviour |
|---|---|---|
| `news` | things that happen: today's 7 categories, plus `news/other` | grouped into stories with corroboration; shown by default |
| `whats_on` | something a resident can go to, with a time and a place: an exhibition, a meetup, a festival day, a free health check | its own story; live until its stated end, else 24 h after its start; hidden by default |
| `classified` | rentals, jobs, for sale, services | its own story; live 3 days after its last post, and a repost refreshes it; hidden by default |
| `flagged` | scam, spam, adult | never published; counted per source |

Groups are fixed in code because behaviour hangs off them. Categories are data in
`config/categories.yaml`. Each category has an id (`classified/rental`), Vietnamese and
English labels, a pin colour, and an optional lifetime override.

**Classification is part of understanding.** The `understand` answer (prompt
`understand/5`) gives the group and category. When no category fits, it also gives a
`proposed_category` and files the item under its group's `…/other` in the meantime. An
operator reviews the proposals and approves one, and the items that proposed it are
understood again.

**The gate stops throwing listings away.** Ad signals become a hint passed to
understanding. A spam pattern match still skips the LLM, but it now gives the item its
`flagged/*` category directly.

**People data is kept, privately.** For `classified`, `whats_on` and `flagged` items, the
answer lists the people in the post with their role and contacts. The LLM still never
sees a contact: each phone number and email is masked as a numbered token, and the
pipeline puts the real value back locally. People and contacts go in a `private` schema
that only an admin role can read. Nothing about people is ever published. The future
`people` and `media_users` tables are filled from these rows without calling the LLM
again.

**Users choose what they see.** The website has three group toggles: news on,
what's-on and classifieds off. It shows category chips for the groups that are on. The
API gets a `groups` filter. With no filter it returns only news, so existing clients see
no change.

## User Stories

### Resident

1. As a resident, I want to see only news by default, so that listings never hide what is happening around me.
2. As a resident, I want to switch on "what's on", so that I can find events, meetups and exhibitions near me.
3. As a resident, I want to switch on classifieds, so that I can find rooms, jobs and things for sale near me.
4. As a resident, I want category chips inside a group (rentals, jobs, for sale, services), so that I see only the kind of listing I need.
5. As a resident, I want a classified pinned at its place when the post gives one, so that I can judge the distance at a glance.
6. As a resident, I want classifieds without a place in the city feed, so that I still see them.
7. As a resident, I want a listing to disappear a few days after its last post, so that I don't chase rooms already taken.
8. As a resident, I want a reposted listing to show once and stay fresh, so that the same room doesn't fill the map.
9. As a resident, I want an event to disappear after it ends, so that the map doesn't show last week's exhibition.
10. As a resident, I want a listing's summary to say what it offers, where and at what price, so that I can decide without opening the post.
11. As a resident, I want to reach the seller only through the link to the source post, so that this site never becomes a directory of phone numbers.
12. As a resident, I never want to see scams, spam or adult content, so that I can trust what the site shows.
13. As a resident, I want new categories to appear with proper Vietnamese and English labels, so that the chips read naturally.
14. As a resident, I want my group toggles kept when I come back, so that I don't set them on every visit.
15. As a resident, I want pins coloured by category, so that I can tell a listing from an incident.

### Client developer

16. As a client developer, I want existing calls with no group filter to return only news, so that my app keeps working unchanged.
17. As a client developer, I want a `groups` filter on the map and the feed, so that I can ask for what's-on and classifieds.
18. As a client developer, I want category ids in `group/name` form in requests and responses, so that a category always says which group it is in.
19. As a client developer, I want a categories endpoint with labels, colours and groups, so that my chips and legends follow the server without an app release.
20. As a client developer, I want an unknown group or category to be a clear 400 error, so that typos are caught.
21. As a client developer, I want cluster counts per category to include the new categories, so that my legend counts stay right.
22. As a client developer, I want changes since to carry new and expired classifieds, so that sync works the same for every group.

### Operator

23. As an operator, I want items with ad signals to reach understanding instead of quarantine, so that listings become useful data.
24. As an operator, I want each spam pattern to carry its flagged category, so that obvious spam is classified with no LLM call.
25. As an operator, I want items matched by a spam pattern to skip understanding, so that spam costs nothing.
26. As an operator, I want empty, too_short, stale and out_of_scope items quarantined as before, so that junk still never reaches the LLM.
27. As an operator, I want to list category proposals that reached 5 items in 7 days, with sample summaries, so that I only review recurring kinds of content.
28. As an operator, I want to approve a proposal with its id, group and labels in one command, so that a new category goes live without a deploy.
29. As an operator, I want the items that proposed an approved category understood again automatically, so that they move into it.
30. As an operator, I want to reject or rename a proposal into an existing category, so that near-duplicates don't become chips.
31. As an operator, I want a list of recurring flagged items no spam pattern caught, so that I can add gate patterns or approve rules for them.
32. As an operator, I want daily per-source figures per group (news %, what's-on %, classified %, flagged %), so that I know what each source is worth.
33. As an operator, I want lifetimes per group in configuration, with a per-category override, so that I can tune how long listings and events stay up.
34. As an operator, I want `categories.yaml` re-read within a minute, with an invalid edit logged and the last valid copy kept, so that it behaves like `quality.yaml`.
35. As an operator, I want removing a category that items still use to be refused, so that published stories never point at a missing category.
36. As an operator, I want the last 14 days of ad-quarantined items and `news/other` items replayed through batches, so that the new groups start with data.
37. As an operator, I want the backfill to stay under the daily spend cap, so that it can't run up a bill.
38. As an operator, I want ops status to show people and contact counts but never values, so that routine checks don't expose personal data.

### Admin (data protection)

39. As an admin, I want people and contacts in dedicated tables only my role can read, so that the pipeline, the server and ingestion never expose them.
40. As an admin, I want each person row to record who produced it (LLM, rule, reviewer or gate regex), so that I know how far to trust it.
41. As an admin, I want phone numbers normalised to +84, so that the same person's posts can be linked later.
42. As an admin, I want contacts linked to their person when the post makes it clear, and stored on their own otherwise, so that nothing is guessed.
43. As an admin, I want people data only for what's-on, classified and flagged items, never for news, so that victims, drivers and suspects are never recorded.
44. As an admin, I want the private tables rebuildable from stored answers and raw items with no LLM call, so that the future people and media_users tables can be filled cheaply.
45. As an admin, I want the LLM never to see a real phone number or email, so that contacts don't leave the host.
46. As an admin, I want the post's author left to the envelope, so that the future media_users link needs no AI.

### Understanding (LLM, rules, reviewers)

47. As a reviewer, I want the review queue to ask for group, category and people like the LLM answer, so that every decider fills the same answer.
48. As a reviewer, I want the guide to say where `whats_on` ends and `news/community` begins, so that my answers match the LLM's.
49. As a rule author, I want a template for the three people groups to extract people, so that rule-handled items aren't missing them in the backfill.
50. As a rule author, I want the golden-set check to compare people fields, so that a template that drops contacts isn't promoted.
51. As the learner, I want flagged examples to become rule candidates like any others, so that repetitive spam soon costs nothing.

### Developer

52. As a developer, I want the category list in one config file read by the pipeline and published to the read model, so that the server and web never hard-code categories.
53. As a developer, I want a one-time migration to map old category ids to new ones in rules, stored answers, stories and the golden set, so that nothing is lost or split.
54. As a developer, I want `understand/5` measured against the golden set before it ships, so that news agreement doesn't drop while classifieds are added.

## Implementation Decisions

### Groups and categories

- **Groups are a closed set in code:** `news`, `whats_on`, `classified`, `flagged`. A group
  decides:
  - whether its items are published (`flagged`: never);
  - whether story assembly may group its items with others (`news` only; `whats_on` and
    `classified` items are always one-item stories);
  - whether `people` is required in the answer (all except `news`);
  - its default lifetime;
  - whether clients show it by default (`news` only).
- **Category ids are `group/name`.** `config/categories.yaml` lists each category with:
  - VI and EN labels;
  - a pin colour;
  - an optional lifetime override;
  - for news categories, the lifetime and story window that `stories.yaml` holds today.
- Every group has a `…/other` category, which can't be removed.
- **Starting categories:**
  - `news/traffic`, `weather`, `utilities`, `incident`, `notice`, `infrastructure`,
    `community`, `other`;
  - `whats_on/event`, `whats_on/other`;
  - `classified/rental`, `job`, `for_sale`, `service`, `other`;
  - `flagged/scam`, `spam`, `adult`, `other`.
- **Lifetimes move from `stories.yaml` to `categories.yaml`:**
  - group defaults: `whats_on` lasts until its stated end, else 24 h after its start;
    `classified` lasts 72 h after its last report;
  - the current news lifetimes become overrides on the news categories.
- `stories.yaml` keeps similarity and compatibility, with ids in the new form
  (`[news/incident, news/traffic]`).
- **Reloading:**
  - The file is re-read within a minute.
  - An invalid edit is logged and the last valid copy stays in force.
  - An edit that removes a category still used by a live story or a stored answer is
    invalid.
  - The file's hash is part of the `understand` stage version: the prompt's category list
    comes from it.
- **Publishing:** the read model publisher publishes the list as a `categories` view (id,
  group, labels, colour, shown by default). Nothing outside the pipeline holds a
  category list.

### Migration

- A one-time migration maps the 8 old ids to `news/*` everywhere a category is stored:
  - understand decisions and examples;
  - rule output templates;
  - stories;
  - the golden set;
  - the read model.
- Old ids are no longer accepted after it runs.

**Built so far (slice K.1):** groups and categories as data, with no change users see:
every item is still news.
- **Groups** (`pipeline/src/categories.rs`, `Group`): the closed set, each with what it
  decides (published, grouped into multi-item stories, `people` required, shown by
  default, and what its lifetime counts from: the last report, or the start for
  `whats_on`). Only the data so far; story assembly by group comes with K.4.
- **`config/categories.yaml`:** the starting categories with VI and EN labels and a pin
  colour (the news ones: the website's labels and colours), each group's lifetime
  (`news` 24 h, `whats_on` 24 h after its start, `classified` 72 h, `flagged` none), and
  per-category overrides. The news categories carry today's lifetimes, and
  `news/incident` and `news/traffic` their 6 h story window (`window_hours`: news only,
  24 h by default), both moved from `stories.yaml`, which keeps `near_m`, the similarity
  bands and `compatible` (`[news/incident, news/traffic]`).
  - Checked on load: ids `group/name` of a known group, no id twice, both labels,
    `#rrggbb`, every group's `…/other`, no lifetime for `flagged` and no window outside
    news.
  - Reloaded like `quality.yaml` (re-read within a minute, an invalid edit logged and the
    last list kept), and also refused when it removes a category something still uses: a
    live story, a stored understanding, an understand example, an active or shadow
    understand rule, or an open understand question's suggestion. A refused copy is checked
    again a minute later.
  - At startup there is no older list to keep: the first check logs (as an error) the
    categories in use that the list lacks, and a person's stored answer under one is
    filed under its group's `other` (logged), so the item goes on.
  - A check the database can't answer (it runs in a savepoint of the item's transaction)
    keeps the last list and is tried again a minute later: it never fails an item.
  - Each stage reads its own copy of the file (as with `sources.yaml`), so for up to a
    minute after an edit two stages may hold different lists, and a category can start
    being used in another transaction just after the check that let an edit drop it.
    Either way a category no longer listed is read as its group's `other`, never as an
    error.
  - Old bare ids still in the database (stored by a pipeline built before the groups, left
    running during the migration) are looked up as their news category: lifetimes,
    windows and `compatible` treat `traffic` as `news/traffic`. The pipeline is meant to
    be stopped for the migration (README).
  - The hash of the parsed file is part of the `understand` stage version
    (`understand-1+<hash>`) and of `assemble`'s (lifetimes and windows live there).
- **The answer:** an understanding's category must be `group/name` of a known group, and
  the understand stage checks it is in the list in force (an LLM answer outside it is
  invalid, like any other field; a rule's is left out). Until `understand/5` (K.3) the
  prompt and its schema still name the 8 bare ids, so every check of an answer (the
  LLM's, a reviewer's, a rule template, a golden label) reads `traffic` as `news/traffic`;
  what is stored is always the new form. `review answer` checks the category against the
  list; `review show` lists the news categories.
- **Migration** (`db/migrations/20261124000000_categories.sql`): the 8 old ids become
  `news/*` in understandings, stories, understand examples, understand rules' outputs,
  rule audits, and the review queue's understand suggestions and answers;
  `config/rules/`, the golden set (`corpus/golden/`) and the engine's test cases were
  edited the same way, and the rule store stores an understand rule's old bare id as its
  news category. The LLM's raw responses stay as answered, and the eval reports in
  `docs/evals/` as written.
- **Publishing:** `read.categories_v1` (id, `group`, `label_vi`, `label_en`, `colour`,
  `shown_by_default`, `position`), from `pipeline.categories`, which the publish stage
  rewrites whenever the read model doesn't hold the list in force: with each item, and
  when its worker finds no item (so as soon as it starts, before any item; a stage's
  `idle` step, which the runner calls when nothing is ready). Only published groups:
  `flagged` categories are never listed.
- **Server and web unchanged:** the server's list is still the 8 bare names. It answers
  and filters on the category with `news/` dropped, so it gives the same answers on the
  2026-11-13 snapshot (bare names) and on stories filed as `news/*`.

Not yet: the rest of this spec (K.2 on). Old bare ids are still accepted in answers
until `understand/5` replaces `understand/4` (K.3): recorded answers and the live prompt
give them.

**Built so far (slice K.2):** numbered masking, the `private` schema and flagged items.
- **Masking** (`pipeline/src/normalize.rs`, `Masker`; `llm::understand_block`): tokens
  are numbered per kind in order of first appearance (`[số điện thoại 1]`, `[email 1]`,
  `[biển số 1]`); the same value (a phone by its `+84` form, an email ignoring case, a
  plate ignoring separators) gets the same token in the item and its contexts, which are
  masked together. The token map holds normalised values (phones `+84…`, emails in lower
  case); nothing stores it.
  - **Stable numbers:** the item is numbered first, then each context's whole text in
    inbox order, before comments are sorted by reactions and before anything is cut to
    the context budget (cut before a token, never inside one). A context added later
    only adds higher numbers, and new reactions renumber nothing. The limit: a context
    whose own text changes (an edited comment, a page fetched again) can shift the
    numbers of contexts after it, so a stored answer's token could then name another
    value.
  - Text already shaped like a token (`[số điện thoại 3]` written in a post) is rewritten
    with round brackets before masking, so only the masker's tokens look like tokens.
  - Emails are masked before phones (`0900…@gmail.com` stays an email), and phones written
    `84…` without the plus, or grouped with hyphens, are phones (the normalizer's flag
    too: `normalize-2`). A mobile's first three digits are written together; after them a
    single space, dot or hyphen may come between any two digits, as people group numbers
    on social media (`0912 345 678`, `033 4230 831`, `0344 31 31 63`, `09333.22232`,
    `+84 9123 45678`; `normalize-3`), so dates (`07-11-2026 09:30`, `08.11.2026`) aren't
    phones. Landlines keep their groups (`028 3829 1234`). North American numbers
    (`778-555-0100`) are phones too, as `+1…` (`normalize-3`). The learner masks an example's expanded text and folds that, so plates
    are found in their capitals. The published summary keeps plain placeholders
  (`[số điện thoại]`): a numbered token would mean nothing to a reader, and one a summary
  echoes back is turned into the plain placeholder. Batch answers
  recorded for items with a phone, plate or email were asked with the old placeholders,
  so their request hash no longer matches and such items are asked again.
- **The `private` schema** (`db/migrations/20261125000000_flagged_and_private.sql`):
  `item_people` (item version, index, name, role, source, decision, written at) and
  `item_contacts` (item version, person or none, kind, value, source, decision, written
  at), with the lists of roles, kinds and sources as checks.
  - **Write path:** `private.replace_item_people(item, source, decision, at, people,
    contacts)` replaces an item version's rows as a whole. It is `SECURITY DEFINER`, owned
    by a NOLOGIN role `private_writer` (nobody's member) that alone has SELECT, INSERT and
    DELETE on the tables. `pipeline_writer` has EXECUTE on it and no table rights at all:
    a `DELETE … WHERE` needs SELECT, so INSERT and DELETE grants would have meant SELECT.
    `private.counts()` gives the counts only (for `observe-pipeline metrics`).
  - **Roles:** `admin_reader` (NOLOGIN) has SELECT on `private`; the login `observe_admin`
    is its member (`db/init-users.sh`; dev password in `db/dev-secrets/`, production's
    `observe_admin_password` in `secrets/db/`). `read_reader` and `ingest_writer` have
    nothing there; the publisher never reads it.
  - **Writer** (`pipeline/src/people.rs`): takes the answer's `people` (name, role,
    contacts of kind and value) and contacts of nobody, swaps tokens for the item's real
    values (a token the item doesn't have is `PeopleError::UnknownToken`, for the caller
    to treat as an invalid answer), normalises values (phones and Zalo numbers `+84…`,
    emails and handles in lower case without `@`, links as written) and keeps a person's
    identical contacts once. Only the gate uses it so far.
- **The gate:** each spam pattern has a `category` (`giveaway` and `click_bait`:
  `flagged/spam`; `easy_money`: `flagged/scam`), a `flagged/*` id that must be in
  `categories.yaml` (next to `quality.yaml`) when the file loads; a category dropped from
  the list later is read as `flagged/other`. A match that fails no other check is
  accepted as flagged (item state `flagged`, verdict accepted with the category), whatever
  its ad signals; with another reason (`out_of_scope`, `too_short`…) it stays quarantined
  for it. The flagged item:
  - is filed in `pipeline.understandings` under its category, decided by
    `gate:<pattern>@<gate version>`, with no summary or mentions;
  - has its contacts found by regex (pipeline spec, "Quality gate") and written with
    source `gate_regex`, person none;
  - goes no further: no other stage takes `flagged` items;
  - flagged on a replay, leaves its story and its publication: the story is worked out
    again from its other members (category and summary from the earliest left), or
    removed when none is left, and clients see `updated` (whether or not the item itself
    was published yet) or `removed` in the changes; open review questions about it are
    withdrawn. Its duplicate links go too: a copy no longer counts as spread on its
    original's story, and an original's copies go back to the duplicate detector (reset
    as a replay from `dedupe` would, and logged in `pipeline.replays`), so one of them
    becomes the original.
  Contacts found by regex: a Zalo group link (`zalo.me/g/…`) is kept as a link, and a
  handle ends before a full stop. Nothing found there can fail the item: a contact the
  writer wouldn't take (blank, `@` only, a token it can't read back) is logged and left
  out.
  A later verdict that isn't flagged, for an item an earlier run flagged, removes the
  gate's understanding and the item's people rows (only then: other items cost nothing
  more). `ad` still quarantines. The gate's version is `gate-2`.
- **Only news until K.3:** `review answer` (and `review::answer`) refuses an understand
  answer whose category isn't `news/*` (or an old bare id): nothing after the gate
  handles the other groups yet. As a defence, the assembler and the publisher refuse an
  item whose understanding is in a group never published (`flagged`), so a stored one
  can't reach a story or a view: the item fails there (its error says why).
- **Metrics:** `source_quality_daily.spam` counts the items settled by spam patterns
  (flagged, or quarantined as `spam` by the older gate); `accepted` no longer counts
  flagged items. `observe-pipeline metrics` ends with the private schema's counts.
- **Tests:** the gate table has a giveaway, a job lure and a click-bait post with links
  (format items: no real spam with contacts is committed; reserved numbers and invented
  handles); the 2026-11-03 Facebook search results run when `corpus-local` is mounted, as
  before.

Not yet: `understand/5` and people from answers (K.3), `ad` as a hint rather than a
reason (K.3), and the rest of this spec.

**Built so far (slice K.3):** `understand/5` and the groups' answer, built and tested with
written answers; **not measured yet**, and the gate still quarantines `ad`.
- **The prompt** (`config/prompts/understand/5.md`): the groups (with the `whats_on` /
  `news/community` boundary and "a deposit or fee first is `flagged/scam`"), the summary
  rule for contacts, `proposed_category` and `people`. Its `{{categories}}` placeholder is
  replaced by the list in force, one line per category (`  - id (English label):
  definition`), from a new optional `definition` field in `categories.yaml` (the news
  ones are `understand/4`'s definitions); without one the line shows the label. The
  rendered prompt is the same bytes for every item while the list doesn't change, so it
  stays the cached prefix. A prompt is treated as `understand/5`-shaped by that
  placeholder, not by its number (`LlmSettings::lists_categories`): `understand/1`–`4`
  keep the old schema with bare ids and no hint, so the live pipeline is unchanged until
  the operator sets `prompt: '5'` in `llm.yaml`. A prompt numbered 5 or more without the
  placeholder is refused when `llm.yaml` loads or reloads (the LLM is off) and when given
  to `llm eval --prompt`.
- **The schema:** `group` (the four), `category` (an enum of the ids in force, all groups),
  `proposed_category` (null or `{slug, label_vi, label_en}`), `people` (name, role and
  contacts of the spec's lists), all required.
- **The ad-signal hint:** the gate's stored `ad_signals` go into the `<item>` block as a
  line `ad signals: phone, price` before the text (only with an `understand/5`-shaped
  prompt, and only when there are some). The eval computes them with `quality.yaml`'s
  gate, as the gate would.
- **The answer** (`pipeline/src/understanding.rs`): `group` (an answer without one, from
  `understand/4`, a rule, an older example or label, is in its category's group),
  `proposed_category`, `people` (`None` for news; a news answer's `[]` is read as none).
  Checked, whoever answers: the category in the group; a proposal only with the group's
  `…/other`, its slug of the id form and not `other`, both labels; `people` present for
  `whats_on`, `classified`, `flagged` and empty for news; roles and kinds from their
  lists. A contact's value by its kind (`pipeline/src/people.rs`): `phone` is exactly a
  phone token, `email` exactly an email token, `zalo` a phone token or a handle, the other
  kinds no token at all; a plate token is never a contact; text written like a token but
  not exactly one of the masker's (`[Số điện thoại 1]`, `[so dien thoai 1]`, `[số điện
  thoại]`; matched without case or accents) is a token the item doesn't have. Outside news
  the summary gives no link (`http…`, `www.…`, `zalo.me/…`, `t.me/…`, `m.me/…`, `fb.com/…`,
  `bit.ly/…`), no `@handle` and no phone or email token, exact or near. Then, against the
  item: every contact token is one the item's masking gives (the item and its contexts
  masked together, as sent). A failed check of an LLM answer is `invalid` (asked again
  once, then review with reason `invalid`), as for any wrong field. A stored LLM answer
  reused on a replay is asked again when a token no longer resolves, or when the
  category it proposed (`<group>/<slug>`) is in the list now (so K.6's approve and replay
  move the item). A stored person's answer that no longer fits (a token gone after the
  item's text changed, or a check it no longer passes) opens a new question with reason
  `invalid` and the old answer as the suggestion; nobody else decides meanwhile.
- **The stage** (version `understand-2+<hash>`): writes the answer's people to `private`
  (source `llm`, `rule` or `review` by what decided; decision = `decided_by`), the real
  values put back for the tokens; a news answer after one that had people (a replay)
  removes the rows. It stores `proposed_category` in a new column of
  `pipeline.understandings` (`db/migrations/20261128100000_understand_5.sql`; null unless
  the category is a `…/other`), for K.6. A `flagged/*` answer moves the item to `flagged`
  and it goes no further, as one the gate flags (on a replay it leaves its story and
  publication, its copies go back to the duplicate detector, open questions are
  withdrawn; the replay log names `understand`). Answered as not flagged after being
  flagged, its flagged copies go back to the duplicate detector too. An item the gate
  flagged that a replay from `dedupe` or `understand` reaches goes back to `flagged` at
  once: no fingerprint, no link, no LLM call (both stages now output `flagged`, so a replay
  from either selects flagged items).
- **Copies of a flagged item** (the duplicate detector): an original flagged by
  understanding (or a person) is still a candidate, and a copy of it is flagged too, filed
  under its category, decided by `dedupe:copy-of:<original>@<version>`, linked to it as a
  duplicate, with no LLM call and no people rows of its own. An item the gate flags is
  never such an original, even flagged on a replay with its fingerprint still stored: a
  spam pattern judges each text on its own, so (as the K.2 note says) its copies go back
  to the duplicate detector and become items of their own, the gate flagging any whose
  own text matches a pattern.
- **Publishing:** outside news, the publisher also removes links and `@handles` from the
  summary (`normalize::scrub_listing`, after `scrub_personal`): a second line of defence
  for summaries stored without the answer check (a rule's, an older one).
- **Same-story questions:** the item's text an LLM or a person is shown is masked before
  it is cut to 600 characters, and cut before a token (`assemble::shown_text`): no part of
  a phone or email is left at the cut.
- **Review:** the question shows the item masked (title, text and expanded text, with the
  same tokens the LLM sees) and its ad signals; `review answer` takes the same fields and
  checks the tokens against the item; `review show` lists every group's categories and the
  people fields. The K.2 rule "only news until K.3" is gone.
- **Rules:** templates have no `people` yet, so a template for `whats_on`, `classified` or
  `flagged` fails validation (people extraction for templates is K.6).
- **Eval** (`pipeline llm eval --prompt 5`): the report adds category agreement on items
  labelled news (to compare with `understand/4`'s), group (every item), group and
  category on items labelled `whats_on` / `classified` / `flagged`, and contacts recall
  (the phone and email tokens of those items that the answer gives to someone). Labels
  may carry `group`, `proposed_category` and `people`.
- **Tests** (`pipeline/tests/understand_groups.rs`, `llm_eval.rs`): format items (a real
  soak row with its text replaced by a room listing, a cat hotel, a deposit-first job
  offer; reserved numbers, invented names) and answers written in `understand/5`'s shape,
  through the LLM stand-in, the whole pipeline and the review queue.

Not yet, and why:
- **No real `understand/5` answer is recorded and the eval hasn't run:** it calls the paid
  API (operator-run), and its items don't exist yet. The write-up in `docs/evals/` comes
  with that run. The done-when's "recorded real answers for the Threads and
  Facebook-search items" is therefore open: those items are in the local corpus only.
- **The ~60 hand-labelled classified, what's-on and flagged golden items** (a blocking
  decision): none is added. The Rust eval reads labels with groups and people already;
  the golden file format's checker (`observe/corpus/golden.py`) doesn't take `group` or
  `people` yet, nor Threads recordings, so it needs that change when the labels are
  written.
- **`ad` is still a quarantine reason:** it is switched off only after the eval passes.
  Until then a listing with 2 or more ad signals never reaches understanding; the hint
  only helps the ones with 0–1.
- **Until K.4**, a `whats_on` or `classified` answer (a reviewer's, or the LLM's once
  `understand/5` is on) goes on to story assembly like news: no one-item stories or group
  lifetimes yet.
- `batch collect` records a batch answer's outcome without the token check; the stage
  checks it when it uses the answer.
- **No database test has run yet** (Docker was down while this was built): the new tests
  are written (`understand_groups.rs`, `llm_eval.rs`, `read_model.rs`, `schema.rs`), and
  only the ones without a database were run.
- **Rollback:** a pipeline built before K.3 can't read what this one stores. Its answer
  type refuses unknown fields, so stored examples, review answers and audits with
  `group`, `people` or `proposed_category` fail there (the item fails, a reviewer's answer
  can't be used). Rolling back means replaying the affected items from `understand` after
  removing those rows, or rolling forward; the migration's down step only drops
  `proposed_category`.

**Built so far (slice K.4):** stories by group, written and checked without a database:
**no database test has run** (Docker was down while this was built). Only the pure tests
ran (`tests/stories.rs`, `tests/metrics.rs`, the context policy's parsing, the migration
order check), with `cargo fmt --check` and `cargo clippy --all-targets`; the SQL was read
against `db/migrations/`, not executed.
- **One-item stories** (`assemble.rs`, version `assemble-2`): a `whats_on` or `classified`
  item gets no candidates and founds a story of its own, so it never joins a news story, a
  news item never joins it, and two listings at one place stay apart. A story keeps its
  group: worked out again, its category and summary are its earliest member's in the
  story's group (a member answered into another group leaves it when it is assembled
  again). When no member is left in its group (each answered into another, waiting
  to be assembled again), it keeps the category and summary it holds. Assembled again (a
  replay), a one-item story's item founds a new story: its id changes (clients see the old
  one `removed` and a `new` one).
- **Reposts** (`stories::story_lifecycle`): outside news, a member's duplicates count as its
  reports. The duplicate detector works the original's story out again whenever a copy is
  linked to it or unlinked (also on a replay), and clients see `updated` only when the story
  is shown, live, and its last report or expiry changed (`assemble::reposts_changed`). A
  news story is left as before: its copies count as spread when it is next worked out.
  Only copies still `accepted` (being deduplicated) or `duplicate` count: a copy the gate
  quarantines on a replay stops counting, and the gate works its original's story out
  again then.
- **The duplicate detector's window** (`dedupe-2`): for an original outside news, it runs
  from the later of its own first sighting and its latest counted copy's, so a room
  reposted every day or two stays one item and one story.
- **A replay that makes an item a copy** (`Duplicate`, or `Flagged` as a flagged post's
  copy) takes it out of the story and publication it had as an original
  (`assemble::withdraw_item`: `removed` or `updated` for clients), so a doubled listing or
  a scam's copy isn't left live.
- **Locks:** taking an item out of its story, releasing its copies and reposts changing
  take the assembler's lock, so they and assembly work stories out one at a time. Order: the
  duplicate detector's lock, then the assembler's; no path takes them the other way.
- **Lifetimes:** `classified` 72 h after its last report or repost; `whats_on` 24 h after its
  start. **Decision:** the answer has no start or end field, so an event's start is its
  first report (the post's time), and "until its stated end" isn't built, as with news's
  `expires_hint`. An exhibition announced days ahead therefore expires a day after the
  post, not after it opens. Giving the answer `starts_at` / `ends_at` is a prompt and
  schema change (`understand/5` is not measured yet, so the cheapest time to add it is
  before its eval).
- **Flagged:** a listing answered as `flagged/*` on a replay leaves its story, which is
  removed (`removed` in changes since), as K.2 and K.3 built for news.
- **Heat** (`signals.rs`) counts only items whose understanding is news (an item with none,
  or an old bare id, counts as before): a listing or an event never makes an area hot, nor
  links its source to a hot area.
- **Context policy** (`config/context.yaml`, `groups`): which groups' unplaced items may ask;
  every published group when left out (the file lists all three); `flagged` is refused.
- **Read model** (`db/migrations/20261128200000_story_groups.sql`): `pipeline.category_group`
  (an old bare id is news); `read.live_stories_v1` and `read.city_feed_v1` gain `group`,
  `read.live_places_v1` gains `newest_group` and `groups` (the groups of its live stories),
  all as last columns: the server's queries (K.7, which reads the group from the id) are
  unchanged. `live_stories` and `newest_category` still count every group; a reader asking
  for some groups works its own out from `live_stories_v1`, as the server does.
- **Metrics:** `source_quality_daily` gains `news`, `whats_on`, `classified`, `flagged`: the
  items understood (or flagged by the gate) in each group. **Decision:** shares are of the
  items given a group, so they add up to 100%. Copies count in none, flagged copies (decided
  by the duplicate detector) included. An item waiting in `in_review` counts when it has a
  current understanding (a same-story or place question), not while an understand question
  about it is open (its row is then an old answer a replay is redoing). `observe-pipeline
  metrics` prints them as a second table.
- **Versions:** `assemble-2` and `dedupe-2`. A version change replays nothing by itself:
  items already assembled keep their stories (a listing assembled before K.4 may still sit
  in a news-like story) until a replay from `dedupe` or `assemble`; K.5's backfill should
  include one.
- **Tests written, not run:** `tests/story_groups.rs` (two reposts of a room listing give one
  story live until 72 h after the second, with `new` then `updated` for clients and the
  source's group figures; posts on day 0, 2 and 3.1 give one story; an exhibition reposted
  that evening still expires 24 h after its start; a published listing that a replay from
  `dedupe` finds to copy an earlier post leaves its story (`removed`), and so does one that
  copies a flagged post; a listing answered as
  flagged on a replay is withdrawn; on the An Phú posts, a classified never joins a news
  story nor takes a news item or another listing), `tests/signals.rs` (a listing and an
  event at Hàng Xanh add no heat), `tests/context.rs` (an unplaced listing asks unless the
  policy leaves its group out). Like K.3's, the listing and the exhibition are format
  items on a Threads source, not the real Threads trial items (those are in the local
  corpus only), and the answers are written, not recorded.

Not yet: the done-when on real items (a real room listing and a real exhibition, and the
Threads sources' figures from a live run), a stated start and end for events (waiting on a
decision), and a repost more than 72 h after the last counted one: it is a new item with
its own story. The server could later filter changes since by group from `story_changes`
(it doesn't record the group; a story's group never changes); `server/` is unchanged.

**Built so far (slice K.5):** the backfill command, written and checked without a database:
**it has not run**, not even its dry run, and **no database test has run** (Docker was down
while this was built). Only the pure tests ran (the preconditions, the plan's refusals, the
gate switch and its warning, and the other pure suites), with `cargo fmt --check` and
`cargo clippy --all-targets`; the SQL was read against `db/migrations/`, not executed.
- **Command** (`observe-pipeline backfill dry-run | run [--part P]… [--source X]
  [--since T]`, `pipeline/src/backfill.rs`): the inbox rows first seen from `--since` up to
  now (by default from 14 × 24 h before now; a backfill split over days gives every run the
  first run's start, so they share one window), in three **parts**, each a batch replay of
  only its own items:
  - `ad_only`, from the gate: items `quarantined` whose verdict's reasons are exactly
    `{ad}` (an item also `too_short`, `stale`, `out_of_scope`… stays quarantined);
  - `news_other`, from understand: items understood as `news/other`, except those an LLM
    answered with a prompt numbered 5 or more (prompts that list the categories: a re-run
    would only reuse the answer), those a person answered (reused too), and those with an
    open understand question. The bare `other` is matched too: K.1's migration rewrote every
    bare id present when it ran, but a pipeline built before the groups and left running
    through it may have stored more (the K.1 note), so the branch stays;
  - `regroup`, from the duplicate detector: items understood into `whats_on` or
    `classified` whose `assemble` stamp is `assemble-1` (the assembler before the groups'
    rules; see the decision below).
- **Machinery:** no new replay or batch path. A replay range may carry a subset
  (`replay::Subset`, K.6 added proposers), which fixes its stage and adds its condition to
  the range's selection; `pipeline.replays` and `pipeline.llm_batches` record it
  (`selection`, migration `20261128210000_backfill_selection.sql`), and
  `20261128230000_selection_stage.sql` checks each subset's stage on both tables (`ad_only`
  gate, `news_other` understand, `regroup` dedupe, `proposers:…` understand). `batch::submit`
  takes a part's stage (gate, dedupe) as well as understand: the questions are still the
  understand stage's, asked as it would ask them now, and the stage later finds each answer
  by its hash after the item has come through the earlier stages again. `batch collect`
  replays the same part it sent.
- **ad_only's questions** are asked with the ad signals the gate in force gives the item now
  (`Understand::regating`), not those of its stored verdict: the re-gated item carries the
  new ones into its hint, so with `quality.yaml`'s signals edited since, the stored ones
  would give another question, and the paid answer would never be found.
- **Cost basis** (`batch::cost_basis`, shared by `submit` and the backfill): the average of
  the latest 200 live understand calls of the model **and prompt** asked (`understand/5`),
  once there are 20; before that, the average of the model's calls of other prompts
  (`understand/4` in practice) × 1.5, said so in the dry run; with only a few of the
  prompt's own calls and no older ones, those few. The daily cap is checked by `submit` as
  before, with every batch not collected yet counted on its day.
- **The dry run** works whatever the preconditions, as long as the database is reachable
  (llm.yaml may be missing, invalid or off: then the questions aren't counted, only the
  items). Per part: items, questions, items already in a batch not collected. Questions
  are counted as `understand/5` would ask them, even while llm.yaml asks `understand/4`
  (the settings with prompt `5` swapped in, as `llm eval --prompt 5` does): an item a person
  answered, a rule decides, or the gate flagged asks nothing. Then the estimated cost
  (questions × cost basis × the batch price share; the live price without a batch section)
  with what the basis comes from, today's spending against the cap and whether the backfill
  fits, and every precondition not met with what to change.
- **The run** is refused, with each reason named, unless: llm.yaml is on, asks a prompt
  that lists the categories (`understand/5`), and has a batch section; and `quality.yaml`
  sets `ad.quarantine: false`. It is also refused, before anything is sent
  (`Plan::refusal`), when an item of the backfill is in a batch not collected yet, when a
  part has more than 100,000 questions, when there are questions and **no cost basis** (no
  live understand call of the model at all: `submit` alone would send them at an estimate
  of 0, out of the cap's reach), or when the whole estimate doesn't fit within what is left
  of today's cap. Then each part is sent; a part with no question replays at once, a part
  with no item is skipped. A part that fails names the parts sent before it.
- **Decision: the gate's switch.** "`ad` stops being a quarantine reason" is a setting,
  `ad.quarantine` in `quality.yaml` (`true` in the repo; left out, `true`, and then not
  part of the gate's hash, so its version didn't change with the setting's arrival). The
  backfill checks it rather than a code version. Set to `false`, `ad` is never a reason,
  and the signals no longer lower the score (this spec, "Quality gate"); they are still
  stored and sent as the hint. With it `false` while llm.yaml asks a prompt that doesn't
  list the categories, ads would land in news: the gate stage logs a warning once per load
  or reload of either file (`quality::ad_switch_warning`), and `observe-pipeline metrics`
  ends with it. Not done: the metrics' `ad` column still counts the `ad` reason, so it falls
  to 0 after the switch; the spec's "share of items with 2 or more signals" is still to
  build.
- **Decision: re-assembly.** `assemble-2` changes nothing for a news item, so news items
  assembled under `assemble-1` keep their stories. An item the backfill re-understands
  (either LLM part) goes through assembly again anyway. What is left is an item already
  understood outside news but assembled by `assemble-1` (a person's answer, or
  `understand/5`, stored by a pipeline built before K.4): it may sit in a news-like story,
  and its reposts were linked with `dedupe-1`'s window. The `regroup` part replays those from
  the duplicate detector (so `dedupe-2`'s window applies too). They ask the LLM nothing in
  the usual case (a person's or the same prompt's answer is reused), so the part normally
  replays at once; it is expected to be empty or nearly so if K.3 and K.4 were deployed
  together. Its one-item stories get new ids (clients see `removed` and `new`). It matches
  `assemble-1` only, so a later assembler version doesn't widen it.
- **Estimate caveats:** `ad_only` questions are an upper bound (an item the duplicate
  detector then finds to be a copy is paid for but not used). Not in the estimate: the live
  calls for items asked again after a context request attaches (the workers do those live,
  under the daily cap).
- **Rollback:** the down step of `20261128210000` (the one that drops the `selection`
  columns) refuses while a batch with a selection is not `replayed`: collect it first.
- **Tests:** `tests/backfill.rs`: the preconditions and the plan's refusals (past one
  batch, no cost basis, past the cap, items waiting; no database: ran); and, written but
  not run, on format items from the Đức Nhuận soak row: the fortnight left by
  `understand/1` with ads quarantined (a sale post quarantined for `ad`, one 15 days older,
  one also too short, the real item understood as `news/other`, a flood as `news/traffic`, a
  room a person filed as a rental and stamped `assemble-1`). The dry run counts 1, 1 and 1
  items with 1, 1 and 0 questions and their cost (understand/1's average × 1.5) while every
  precondition is unmet; the run is refused for them and for a tight cap with nothing sent.
  Ready, with the `price` signal renamed in quality.yaml since the quarantine, the run sends
  two batches and replays `regroup` at once, refuses a second run while they wait, and after
  `batch collect` and the workers the sale post (re-gated with the renamed signal) is a
  one-item `classified/for_sale` story with no live call, the real item `news/other` by
  `understand/5` and not selected again, the room `assemble-2` in a story of its own, the
  others untouched. Also: `--part`, `--source` and `--since` narrow the plan; with no live
  call the run is refused; a failing second batch names the first, and a re-run with
  `--part` for the rest sends them. `tests/quality.rs`: the switch and its warning (ran).

Not yet: the real run, and so the done-when (counts and cost from the live inbox, the batches
within the cap, the snapshot). It waits on K.3's eval, which waits on the hand-labelled
golden items.

**Runbook (operator; after K.3's eval passes):**
1. **Preconditions, in this order.** The eval is written up in `docs/evals/`.
   1. In `config/llm.yaml`, set `tasks.understand.prompt: '5'` and keep (or add)
      `batch: {price_share: 0.5}`.
   2. Only then, in `config/quality.yaml`, set `ad.quarantine: false` (the other way round,
      ads land in news meanwhile; the gate logs a warning and `metrics` shows it).
   Both are re-read within a minute; from then on live items take the new path, and the
   backfill covers the window before. Check the worker logs show the new gate version
   (`gate-2+config-…`, changed by the switch) and no `ad.quarantine` warning, and that the
   understand calls since are `understand/5` (`make psql`, then `SELECT prompt_version,
   count(*) FROM pipeline.llm_calls WHERE called_at > now() - interval '1 hour' GROUP BY 1`)
   before going on.
   `make pipeline CMD="batch list"` shows no batch `submitted` or `answered`.
2. **Dry run.** `make pipeline CMD="backfill dry-run"`: per part, items and questions; the
   estimated cost and what it is based on (until 20 live `understand/5` calls, understand/4's
   average × 1.5); today's spending against the cap; "preconditions: all met". Note the
   printed start: if the backfill is split over days, give every later run
   `--since <that start>`.
3. **Run.** `make pipeline CMD="backfill run"` (with the same `--part` / `--source` /
   `--since` as the dry run that fitted). It prints each part's batch, or that it replayed at
   once.
   - **Refused for the budget:** run one part a day (`--part ad_only`, `--part news_other`,
     `--part regroup`) or per source (`--source …`), with the same `--since`; raise the cap
     only as a decision.
   - **Refused for no cost basis:** let the live pipeline run with `understand/5` until it has
     made some calls, then dry-run again.
   - **A part failed** (the error names the parts sent before it): run again with `--part`
     for the parts not sent; the ones sent are in their batches.
   - **From the run to the last `batch collect`, freeze `quality.yaml`, `categories.yaml` and
     `llm.yaml`:** each batch's questions are matched to the stage's by hash, and an edit of
     any of them (a signal, the list, the prompt or model) makes the paid answers unusable;
     the items are then asked live.
4. **Collect.** `make pipeline CMD="batch collect"` until every batch is `replayed` (answers
   come within 24 h; `batch list` shows each batch's cost). The workers then take the reset
   items through the pipeline; unsure or invalid answers wait in `review`. Items asked again
   after a context request are asked live (not in the estimate). Check
   `make pipeline CMD="metrics"`: the group shares per source, the day's cost, and no
   warning line at the end. Don't roll the `20261128210000` migration back while a batch
   with a part is not replayed: its down step refuses.
5. **Snapshot.** Once the workers are idle: `make read-snapshot DATE=yyyymmdd`, which writes
   `corpus/snapshots/read-yyyymmdd`. Before committing it, check it holds no contact: grep
   its JSON lines for phone numbers written any way (`grep -nE '0[0-9 .-]{9,13}|\+84[0-9 .-]+'`,
   which also catches spaced and dotted numbers; check each hit by eye: a date or an amount
   can match), emails (`[^ "@]+@[^ "@]+\.[a-z]+`) and `@` handles; any real contact means a
   summary the publisher didn't scrub, a bug to fix (and a snapshot to take again), not a line
   to edit. Add its files to `corpus/manifest.yaml` as the 2026-11-13 snapshot's are.
6. **Then K.7 and K.8** switch from the `read-20261113-groups` overlay to it:
   `server/internal/api/api_test.go` (`snapshot`) and the e2e seed in `compose.test.yaml`
   (`--snapshot`), with the expected values in the server tests and `web/e2e/groups.spec.ts`
   read again by hand from the new snapshot (real listings instead of the overlay's four).
   The overlay can then be retired.

**Built so far (slice K.6):** proposals, approval and people in rules, written and checked
without a database: **no database test has run** (Docker was down while this was built,
and again for the review fixes), and no command has run against a real database or real
items. Only the pure tests ran (`tests/categories_file.rs`, the rule and validator tests in
`tests/engine.rs` and `tests/learning.rs`, and the other pure suites), with `cargo fmt
--check` and `cargo clippy --all-targets`; the SQL was read against `db/migrations/`, not
executed.
- **Commands** (`observe-pipeline categories …`, `pipeline/src/proposals.rs`):
  - `proposals [--days 7] [--min 5]`: per exact `group/slug`, the items whose current
    understanding proposes it and was given in the window (`understood_at` after `now` − 7
    days, up to `now`), at least `--min` of them, most first, with the labels most of them
    gave and the 3 newest summaries. A proposal already decided (approved, merged or
    rejected) or listed in `categories.yaml` (an operator's hand edit too) isn't shown.
  - `approve <group/slug> --vi … --en … [--colour #rrggbb] [--definition …]`: checks the id
    (a known group, not `other`), the labels and definition (one line each) and the colour
    (default: the group's `other`'s), writes the category into `categories.yaml` and replays
    its proposers from understand. It ends by printing how many items still propose it (the
    workers move them as they understand them again), and reminds the operator to commit the
    file. Run again for a category already in the file, it writes nothing and replays
    whatever still proposes it.
  - `approve <group/slug> --into <existing id>`: the existing category must be listed, in the
    proposal's group, and not its `other` (use `reject`); the proposal must not be listed
    already and must have been proposed (an item proposes it now, or it was decided before).
    The decision is recorded and the proposers replayed. The understand stage files every
    answer proposing that slug (a stored one, a new LLM answer, a person's) under the
    existing category and clears the proposal, so the items move with no new LLM call
    (their earlier answer is used again) and later proposals of it go there too. The file is
    unchanged. Items once merged no longer carry the proposal, so a later `approve` of the
    same slug doesn't move them back (it replays only what still proposes it). The merge
    target can't be removed from the file while items use it (K.1's check); removed anyway
    (a list loaded at startup without it), the stage no longer settles into it: such answers
    stay under `other` with their proposal, and what is stored under it is read as the
    group's `other`.
  - `reject <group/slug>`: recorded; the items stay under `other` with their proposal.
    Refused, as a merge is, for a category listed or never proposed.
  - `flagged [--days 7] [--min 2]`: per signature and category, the items the LLM filed
    under `flagged/*` in the window (`decided_by` `llm:…`, so neither a spam pattern nor a
    rule decided them), with a count, the latest time and the newest summary. **Decision:**
    "recurring" is 2 or more items by default.
- **Decisions are stored** in `pipeline.category_proposals` (migration
  `20261128220000_category_proposals.sql`): the proposed id, `approved` / `merged` /
  `rejected`, the category merged into, how many items proposed it, when. A later decision
  replaces an earlier one.
- **One approval at a time:** `approve` and `--into` hold a database advisory lock from
  reading `categories.yaml` to the end of the replay (or the batch's sending).
- **Order of an approval:** every check first (the id, the labels, the file with the line
  added, and above the batch threshold that a batch can be sent: llm.yaml on with a batch
  section, and the estimate, every proposer asked at the live average and the batch price,
  within what is left of today's cap); then the file is written; then the decision is
  recorded; then the proposers are replayed. **Decision:** the decision is recorded before
  the replay, not after it, because the stage's guard (below) reads it: a worker that
  hasn't re-read the file yet must know the category was approved. A replay or batch that
  fails puts the earlier decision back (or none), and the error says the file is written
  and to run `approve` again to replay.
- **Writing `categories.yaml`** (`categories::add_category`, `write_atomically`): one line in
  the file's own one-line form, inserted just before the group's `…/other` line (the prompt
  lists a group's categories in file order, `other` last); labels and definition in single
  quotes; every other byte unchanged, comments included. The result is loaded as the stages
  load it, and the new category read back with its labels, colour and definition, before
  anything is written. It is written to a new file of a random name in the same folder
  (created only if no file has that name), flushed, and renamed over the old one, keeping
  its permissions; just before the rename the file is read again, and if it changed since
  it was read (an operator's edit) nothing is replaced. A symbolic link is kept: its target
  is replaced. After the wait below, the file must still list the category for the replay
  to run. The running workers pick it up within a minute (their reload compares the
  content), and the `understand` and `assemble` stage versions change with the list's hash,
  as K.1 built.
- **Where it is written:** `pipeline-ops` alone mounts the config folder writable
  (`compose.yaml`); the workers' mount stays read-only. The host's `config/` must be
  writable by `OBSERVE_UID:OBSERVE_GID`; the approved file must be committed back, or a pull
  or reset of the checkout reverts it; `--config-dir` only helps if it is the workers' own
  folder (README).
- **The replay** uses the existing machinery: a replay range may now name a subset
  (`replay::Subset`): a backfill part (K.5's `Selection`), or `Proposers(<group>/<slug>)`,
  the items understood under the group's `other` that propose that slug, from understand,
  over the whole inbox. The replay log and batches record it as `proposers:<group>/<slug>`
  (the selection checks allow it, and K.5's stage check ties it to understand), and `batch
  collect` replays the same items. The name read back is checked as a category id before it
  is written into the selection's SQL.
  - **Decision: the batch threshold** is 50 proposers (`proposals::BATCH_ABOVE`), for an
    approval and for a merge. Above it the replay is a batch (`batch::submit`; a merge's
    questions are usually none, since earlier answers are used again, and it then replays at
    once). At or below, the replay is live: the workers ask the LLM, under the daily cap.
  - **The reload race:** a worker still holding the old list (it re-reads within a minute)
    would use the old answer again and leave the item under `other`. **The guard is in the
    stage:** an item whose stored understanding proposes a category approved in
    `pipeline.category_proposals` that the worker's list lacks fails transiently before
    anything is asked (retried after its backoff, by when the worker has re-read the file);
    so does an answer proposing it, from any decider (`settle_proposal`). `approve` still
    waits 65 s before a live replay (`Ops::reload_wait`), so the items usually don't wait.
  - An approved category makes the stored LLM answers that proposed it unusable (K.3's
    `earlier_answer`), so those items are asked again with the new list; what the LLM then
    answers is what they get. A person's or a rule's answer proposing it is filed under it
    directly.
- **Proposals and learning:** an answer that proposes a category is no example for a rule
  (the learner leaves it out: a rule learned from it would file such items under `other`
  for good, without the proposal), and answers agree only with the same proposed slug, if
  any (a rule never proposes). An audit compares the rule's answer with the LLM's as the
  stage would file it (`settle_proposal`), so a rule giving the merged category agrees with
  an LLM answer proposing the merged slug.
- **People in rules** (`rules.rs`): an understand template's `output.people` is required for
  `whats_on`, `classified` and `flagged` and refused for news, so a template for those groups
  without people extraction fails validation (when a rule file is loaded, and when the
  learner checks what `write_rule` wrote). A person is `{name, role, contacts}`, the name a
  template; a contact is `{every: phone | email, kind}` (every phone or email token of the
  item, in the masker's order; a phone as a `phone` or `zalo` contact, an email as an
  `email`) or `{kind, value}` (a template, for a handle or link as written; never a `phone`
  or `email`, which come from tokens). Other shapes are refused. A rule reads the item's
  unmasked text, but never puts a real phone or email in its answer: contacts come from the
  item's tokens (as the LLM is shown them), and a filled name, contact value, summary or
  mention (place or district) that holds a phone or email makes the rule not apply, in every
  group (the answer is stored outside `private`, and the summary is published). The stage
  writes a rule's people to `private` with source `rule`, as K.3 built.
  `config/prompts/write_rule/2.md` describes `people` to the rule writer (llm.yaml's
  `write_rule.prompt: '2'`); `1.md` is kept as it was.
- **Comparing people:** answers agree (`Understanding::agrees`: the learner's examples, shadow
  trials, audits) only with the same people: the same folded names, roles and contacts
  (kind and token), in any order. The golden-set check compares them too, for a label that
  lists people. Tokens are numbered from the same text everywhere: the stage, the golden
  items and the learner's examples mask the normalizer's display text (and `write_rule` is
  shown the expanded text masked after it, with the same numbers).
- **Tests:** pure (ran): the approved line and nothing else changed, labels and definition
  quoted and read back, refusals, the reload picking up the written file and no temporary
  file left, a file edited since it was read not replaced, a symbolic link kept, the
  proposers' name and its check; a classified template without people refused, impossible
  contact shapes refused, a listing template giving every phone and email token, a filled
  contact value, summary or mention holding a phone making the rule not apply (each next to
  a control that applies); the validator refusing a rule that drops a contact or doesn't
  propose what its example proposes, the golden check comparing people (through
  `golden_inputs`), a learned classified template without people failing validation.
  Written, not run (`tests/category_proposals.rs`, format items: six pet posts understood an
  hour apart and four aquarium posts on the Đức Nhuận row, answers written in
  `understand/5`'s shape with different summaries and labels; `tests/learning.rs`): the six
  are listed with the labels four of them gave and the three newest summaries, newest
  first, and the four aren't; exactly 7 days after the first, five are counted, an hour
  later none is listed; a category added by hand is no longer listed; approving writes the
  line and records the decision, a worker at the same minute (one `Pipeline` across runs)
  makes the items wait with no LLM call, and after its re-read they are asked again and move
  into `classified/pet_care`, the stage version carries the new hash, the published list
  has it, approving again does nothing; with a threshold of 2 the approval sends one batch
  `proposers:classified/pet_care` and `batch collect` moves them with no live call; without a
  batch section it is refused with the file and the decisions unchanged; `--into
  classified/service` moves them with no LLM call and the file unchanged, and a later post
  proposing it goes there too; an active rule giving the merged category is audited as
  agreeing; a merge into an unknown category, another group or `other`, of a listed or
  never-proposed id, is refused; a rejected one isn't listed; two flagged job offers of one
  format are listed by signature; an answer proposing a category is no learning example.

Not yet, and why:
- **The done-when on replayed real items:** the proposals of real items come only after
  `understand/5` runs (K.3's eval and K.5's backfill, operator steps); here they are format
  items with written answers.
- The cap check before an approval's batch has no test of its own (it needs recorded live
  costs near the cap); `batch::submit` checks the cap again as for any batch.

**Built so far (slice K.7):** the server's groups and categories (`server/internal/api`,
`categories.go`), tested over HTTP on the 2026-11-13 snapshot with a groups fixture on
top: the K.5 snapshot doesn't exist yet.
- **Selection:** map, clusters and feed take `groups` and `categories`; place detail and
  changes since take `groups` only (they never had categories); story detail neither: it
  gives a story of any published group, and one of another group (`flagged`, which the
  pipeline never publishes) is `not_found`, as a defence. Neither parameter: `news`.
  A named category implies its group and narrows it: the answer is every category of the
  groups named with no category named, plus the categories named. So
  `categories=classified/rental` is rentals alone (no news), and
  `groups=news&categories=classified/rental` is all news and the rentals.
- **Known ids:** a group is one of the published three (`flagged`, or anything else, is a
  400); a category must be in `read.categories_v1`, which the server reads when a request
  names one and keeps for the cache interval (`OBSERVE_SERVER_CACHE_SECONDS`; with no cache,
  on every such request). One read at a time (requests meanwhile wait for it, each as long
  as its own context); a read that fails keeps the list held, logged. The server holds no
  category list. An empty list (a publisher
  that hasn't run yet) makes every `categories` filter a 400; unfiltered calls still work.
- **Bare ids:** the 8 names of before the groups (`traffic`) are read as `news/traffic`;
  any other bare name is a 400 (`rental`, or a news category added since). They are
  answered with full ids and a `Deprecation: @1795824000` header (2026-11-28, RFC 9745),
  kept in the cache with the answer and exposed to browsers by CORS. No `Sunset` date is set: the release that
  drops them is to decide.
- **Answers:** every story (story objects, the map's story briefs and segments) carries
  `category` as the full id and `group`; cluster counts are keyed by full id, so new
  categories are counted with no server change. A category stored bare (the 2026-11-13
  snapshot, captured before K.1) is answered as `news/<name>`. The group is read from the
  id (`split_part(category, '/', 1)`, which `pipeline.categories` checks equals the
  group), not from a `group` column: the read views don't have one yet (K.4), and the
  server needs none.
- **A place** shows the stories of the groups asked for: its pin's newest story, its
  count and its detail's `live_stories` are worked out from them, never from
  `live_places_v1.newest_category` / `live_stories` (which count every group). A place
  with none of them is `not_found` in its detail.
- **Changes since:** a changed story that is live but outside the groups asked for comes
  as `removed`, so a story moved to another group on a replay leaves a client that doesn't
  ask for that group; a client that never held it ignores the removal. Removed stories
  aren't filtered (their group is no longer known).
- `GET /v1/categories` gives `{"categories": [{id, group, label_vi, label_en, colour,
  shown_by_default}]}` in the list's order; health also checks `read.categories_v1`.
- **Snapshots:** `scripts/read-snapshot.sh` now captures `pipeline.categories`
  (`categories.jsonl`), and the loader loads it when a snapshot has one. An **overlay**
  folder (`overlay.yaml` naming its `base`) adds rows of the same files on top of a
  snapshot, in its transaction and time shift. `corpus/snapshots/read-20261113-groups` is
  one: the list as K.1 publishes `config/categories.yaml`, and four invented, scrubbed
  stories (9001 `classified/rental` at Chợ Bà Chiểu, 9002 `classified/job` city-wide, 9003
  `whats_on/event` at Bảo tàng Mỹ thuật, 9004 `classified/for_sale` at Ga Metro Bến Thành,
  which has news story 223). The server tests and the end-to-end seed load it.
- **Tests** (`groups_test.go`, and the earlier files' expectations moved to full ids): no
  filter gives news only, as before (44 feed stories, 31 places in clusters); `groups`
  bring the listings and the event on the map, in the feed and in place detail; a category
  implies and narrows its group; cluster counts include the new categories, and a category
  added to the read model later (with a story moved into it) is counted and filtered with
  no release; the list is read again after the cache interval; unknown or `flagged`
  ids are 400; bare ids answer with `Deprecation`; changes follow the groups. The selection
  rule, and the list's read once at a time and kept after a failed read, also have unit
  tests (no database); a story of a group never published is not found; the server role
  can't read `pipeline.categories`.

Not yet: the checks on the K.5 snapshot (real listings instead of the fixture's four);
when it is captured, the tests move to it and their expected values are read again by
hand.

**Built so far (slice K.8):** the website's groups and chips (`web/src/lib/groups.ts`).
- **Group toggles** under the header: news, what's on, classifieds (news on at the first
  visit), kept in local storage (`observe.groups`; a refused or damaged entry is news);
  never down to none. Changing a group shows every chip of the groups on again.
- **Chips** for each category of the groups that are on, in the server's order, labelled
  and coloured from `/v1/categories` (Vietnamese labels for `vi`, English for any other
  language; the id when the list doesn't have it, or before it loads). The web has no
  category list or category messages any more; groups and states keep theirs.
- **What is asked:** every chip shown is `groups=` (the groups that are on); chips
  narrowed is `categories=` (the chosen ids). A place's popup asks its detail for those
  categories' groups and keeps the chosen categories.
- **Pins** take their newest story's category colour from the list; a story's category
  label stays dark text with a colour swatch (the colours fail contrast as text).
- The list is tried again on failure (after 1 s, doubling up to a minute). The map and
  feed ask once per change of what is asked for (the list arriving changes nothing at a
  first visit).
- **Listings and events** (any group but news) show category, summary, time and source
  link, with no state or sources count, in popups and feed rows. The link is named by its
  site alone (`www.threads.com`), never by a title or label, which could carry a contact.
  The main guarantee that no contact is shown is the publisher's scrub (summaries masked,
  no title or label for community sources); the site adds nothing of its own (no masking
  of text). The browser test checks every pin's popup and the feed for phone numbers, with
  the pattern checked against written numbers first, and that the rental's masked
  `[số điện thoại]` is what shows.
- **Tests:** unit tests for the filter parameters, the saved groups and labels; browser
  scenarios (`web/e2e/groups.spec.ts`) on the groups fixture: listings hidden at first,
  shown by their toggle and kept after a reload; a listing's popup and feed row with
  summary, time and `https` source link in a new tab; no phone number in any popup with
  every group on; chips from the server, narrowing the feed, the map and a popup, in both
  languages; with "Thông báo" and "Mua bán" chosen, the station's popup keeps the
  motorbike and drops the metro exits (news, infrastructure) that its detail gives; the
  museum's event with what's on. The earlier scenarios run on the same fixture, news only.

Not yet: the same scenarios on the K.5 snapshot.

### Quality gate

- **`ad` is no longer a quarantine reason.** Ad signals are still computed and stored in
  the verdict, and go to understanding as a hint ("ad signals: price, contact").
  - A single signal no longer lowers the score.
  - The `ad` share in the metrics becomes the share of items with any 2 or more signals,
    for comparison with before.
- **Each spam pattern gets a `category`** (a `flagged/*` id, checked against the category
  list). A matched item:
  - is accepted with that category (verdict `flagged`), and skips the duplicate detector,
    understanding and every later stage;
  - has its contacts extracted by regex: phones (the normalizer's pattern), emails, Zalo
    numbers and handles, Telegram handles, URLs. These are stored with source
    `gate_regex`, with no name or role.
- `empty`, `too_short`, `stale`, `future_time` and `out_of_scope` quarantine as before.
- **Ad and Vietnamese job patterns:** the `sale` and `hiring` signals get the job and sales
  wording seen in the Threads trial. That's tuning, not a new rule.

### Masking with numbered tokens

- `mask_personal` numbers its placeholders per item: `[số điện thoại 1]`, `[email 1]`,
  `[biển số 1]`. The same value gets the same token within an item and its contexts.
- The token map (token → real value) is computed locally and never stored. It's derived
  again from the raw item whenever it's needed, which is deterministic, so a stored
  answer plus its raw item always gives the same contacts.
- Answers (LLM, rule, reviewer) refer to contacts by token. Handles and URLs aren't
  masked today and stay as written.
- The private-table writer swaps tokens for values. A token the item doesn't have makes
  the answer invalid, which sends it to review, like any other schema violation.

### The understand answer (`understand/5`)

- New fields:
  - `group`;
  - `category`, an id from the list;
  - `proposed_category`: null, or `{ slug, label_vi, label_en }` inside the same group,
    used when the answer files the item under `…/other` because nothing fits;
  - `people`: a list.
- **`people` shape:**

  ```json
  "people": [
    { "name": "Anh Tuấn", "role": "landlord",
      "contacts": [{ "kind": "phone", "value": "[số điện thoại 1]" },
                   { "kind": "zalo",  "value": "[số điện thoại 1]" }] }
  ]
  ```

  - `role`: seller, landlord, employer, recruiter, organizer, service_provider,
    scammer_suspect, other.
  - `kind`: phone, zalo, facebook, telegram, email, url.
  - Contacts with no clear owner go in a person with an empty name and role `other`.
- **Validation:**
  - the category must be in the group;
  - `people` must be present (possibly empty) for `whats_on`, `classified` and `flagged`,
    and empty for `news`;
  - every token must exist in the item.
- **The prompt:**
  - the category list, with each category's one-line definition, comes from
    `categories.yaml`;
  - it carries the ad-signal hint;
  - the summary rule adds: no phone numbers, handles, emails or "contact me" wording;
    a listing's summary says what is offered, where and at what price;
  - the stable prefix stays byte-identical across items, so the list is part of the
    cached prefix.
- `docs/understand-guide.md` gets:
  - the groups;
  - the `whats_on` vs `news/community` boundary: something to go to, with a time and a
    place, is `whats_on`; a report about local life, or a ceremony already held, is
    `news/community`;
  - the classified categories;
  - the flagged categories: a job or loan that asks for a deposit or fee first, or
    promises easy money, is `flagged/scam`;
  - `people`.
- The review queue's answer form gains the same fields. Reviewers see the masked text,
  like the LLM.

### People and contacts (private schema)

- **A new schema `private`** with two tables:
  - `item_people`: item version, index in the answer, name, role, source (`llm`, `rule`,
    `review`, `gate_regex`), decision reference, written at;
  - `item_contacts`: item version, person (nullable), kind, value normalised (phones to
    +84, handles lower-cased), source.
- Rows are replaced as a whole for an item version whenever its decision changes (on
  replay or approval).
- **Roles:**
  - a new role `admin_reader` (granted to a new login `observe_admin`) has SELECT on
    `private`;
  - `pipeline_writer` has INSERT and DELETE on `private` but no SELECT;
  - the server and ingest roles have nothing on `private`.
- The read model publisher never reads `private`.
- **Retention:** kept forever (decided 2026-11-24); replay replaces an item's rows, nothing
  ages them out. `private` is included in backups.
- The future `people` and `media_users` tables are built from these rows and from the
  envelope's author. Linking `flagged/*` categories to users happens then, not here.

### Proposals and approval

- Proposals are stored per item: slug, labels, the decision.
- `pipeline categories proposals` lists proposals with ≥ 5 items in 7 days, grouped by
  exact slug within their group, with counts and 3 sample summaries.
- `pipeline categories approve <group/slug> --vi … --en … [--colour …]`:
  - writes the category into `categories.yaml`;
  - replays understand for the items that proposed it (through a batch when there are
    more than the batch threshold).
- `--into <existing id>` replays the items into an existing category instead, and records
  the slug as rejected so it isn't listed again. `reject <slug>` only records it.
- `pipeline categories flagged` lists signatures of `flagged/*` items decided by the LLM
  that no spam pattern caught, with counts. Nothing is learned automatically from it.

### Story assembly, lifetimes and publishing

- Story assembly only groups `news` items.
- A `whats_on` or `classified` item becomes a one-item story. Its reposts are already
  linked by the duplicate detector, and a duplicate refreshes its story's last report.
- A story's group is its category's group, and never changes. Replay may change the
  category within or across groups. A story that moves to `flagged` is withdrawn
  (published as a removal in changes since).
- `flagged` items never become stories, never count for heat, and never request context.
- **Signals:**
  - heat counts `news` only;
  - hot areas are unchanged, so classifieds never make an area hot.
- Context requests: `classified` and `whats_on` items without a place may request
  context like news. The policy can turn this off per group in `context.yaml`.
- `live_stories` and `live_places` gain the group. A place's newest category is chosen
  among its live stories of the requested groups.

### Server API

- Map, feed, place detail, changes since and clusters take `groups=a,b`, default `news`.
- Map, clusters and feed also take `categories=` with `group/name` ids, and a category
  implies its group. Place detail and changes since take `groups` only.
- Story detail takes neither: it gives any story of a published group.
- `GET /v1/categories` returns the published list.
- The server loads the list from the read model and refreshes it on its cache interval.
  An unknown group or category is a 400.
- Responses carry `category` as the full id and add `group`.
- API version: a minor change (additive), apart from the category id form. Old bare ids
  (`traffic`) are accepted and answered as `news/*` for one release, with a `Deprecation`
  header.

### Website

- Three group toggles in the header (news on, what's-on and classifieds off), kept in local
  storage.
- Chips for each category of the groups that are on.
- Labels and colours come from `/v1/categories`, falling back to the id.
- Popups and feed rows for classifieds show summary, time and the source link.

### Metrics and backfill

- Per-source daily figures add group shares (news, what's-on, classified, flagged) and
  the share settled by spam patterns.
- **Backfill**, after `understand/5` passes its eval:
  - replay from the gate the items whose only quarantine reason was `ad` in the last 14
    days;
  - replay from understand the `news/other` items of the last 14 days;
  - both as Message Batches, under the daily spend cap, with a dry-run count and cost
    estimate first.

## Testing Decisions

- **A good test feeds the system through its agreed seam and checks what a caller can
  see.** That means published views, API responses, private-table rows read as the admin
  role, and command output. Expected values come from real items checked by hand, never
  from re-computing them the way the code does. No new seams: every slice uses one that
  exists.
- **Seams used:**

  | Seam | What it proves | Prior art |
  |---|---|---|
  | Whole pipeline: inbox → read model + `private` | groups through every stage; classifieds as one-item stories; flagged never published; people rows with real values swapped back for tokens; role grants (the server role can't read `private`; the pipeline role can't SELECT it) | `pipeline/tests/pipeline.rs`, `read_model.rs`, `understand_stage.rs` |
  | Decision engine / LLM adapter with recorded real `understand/5` responses | answer validation (category in group, people required, unknown token → review); numbered masking in the outgoing request; byte-identical cached prefix with the list from config | `pipeline/tests/llm_stage.rs`, `engine.rs` |
  | Gate tables | ad signals no longer quarantine; each spam pattern gives its flagged category and regex contacts; the 2026-11-03 Facebook ads and the 2026-11-14 Threads classifieds | `pipeline/tests/quality.rs`, `quality_stage.rs` |
  | Learning loop | a template for a people group without people extraction fails validation; the golden-set check compares people | `pipeline/tests/learning.rs` |
  | `pipeline-ops` commands | proposals threshold and grouping; approve writes the YAML and replays; `--into`; an invalid categories edit is refused at reload | `pipeline/tests/batch_replay.rs`, the reload tests |
  | Server HTTP against a new real read-model snapshot | `groups` default and filters, full ids, bare-id compatibility, `/v1/categories`, 400 on unknown ids | server tests on `corpus/snapshots/read-20261113` |
  | Web browser scenarios on the same snapshot | toggles, chips from the server, classified popups with source link and no contact | the web's existing browser scenarios |

- **Real data:**
  - the Threads trial items (`recent:tphcm`, `tag:tphcm`) and the 2026-11-03 Facebook
    search ads, which have personal data and stay in the local corpus;
  - about 60 classified, what's-on and flagged items hand-labelled into the golden set,
    including people with tokens;
  - recorded real `understand/5` answers for them;
  - a new read-model snapshot after the backfill, scrubbed, for the server and the web.
- **Private data in tests:** fixtures with real contacts stay in `corpus-local`. Committed
  fixtures for the people path use public listings, trimmed, or real items with the
  contact values replaced by reserved numbers (+84 9000 000xx) before committing. The
  token mechanism doesn't care which.
- **Eval (`pipeline llm eval`, operator-run):**
  - `understand/5` must not lower news category agreement below `understand/4`'s last
    measured figure;
  - on the new items: group agreement ≥ 90%, category agreement ≥ 80%, contacts recall
    ≥ 90% (every token in a listing assigned to some person);
  - the result is written up in `docs/evals/`.

## Out of Scope

- The `people` and `media_users` tables, linking users across posts, and marking users by
  their `flagged/*` posts.
- An authenticated admin view on the web. `observe_admin` is a database login for now.
- Publishing any contact, or contacting sellers through the site.
- Grouping proposals by meaning (only by exact slug), and automatic category approval.
- Automatic spam patterns: the gate's patterns stay hand-written.
- Personal filters beyond group and category toggles (saved searches, price filters,
  notifications).
- Structured listing fields (price, area in m², salary) beyond what the summary says.

## Further Notes

- **Why understanding classifies, not the gate:** the gate's patterns are cheap but blind to
  meaning. Half of the Threads classifieds carried ad signals, and the other half
  didn't. One LLM call already reads every accepted item, and adding fields to its answer
  costs output tokens, not a second call. Rules take over recurring listing formats as
  they do for news.
- **Cost:** understand calls on `recent:tphcm`-like sources roughly double until rules learn
  the listing formats. Watch the daily cost report after the gate change. If it nears the
  cap, set the threads sources' interval down before raising the cap.
- **Risk: the people data.** The `private` schema is the first place the system keeps
  personal data on purpose, and keeps it forever. Before the future people tables, decide
  who gets `observe_admin` and how a person asks for deletion.
- **Risk: masked handles.** Zalo numbers are usually phone numbers, so tokens cover
  them. Facebook and Telegram handles aren't masked and reach the LLM as written, as they
  do today.
