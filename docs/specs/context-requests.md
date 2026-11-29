# Spec: Context requests (more about an item that has no place)

Status: ready for implementation · 2026-11-12, revised twice that day:
- after the architecture review: context offers at ingest, and the context request ledger
  with answers and acknowledgement
- as an open area: a resolver catalog, so new ways to get context (a link in a post or a
  comment, another platform's posts) are added as resolvers the pipeline can choose

Terms: see `GLOSSARY.md`. Builds on `docs/specs/ingestion.md` (job runner, scraper
contract, platform modules, inbox) and `docs/specs/pipeline.md` (understand, signals).
Replaces the "comment requests" of `docs/design-v0.3.md`.

## Problem Statement

Many items say something is happening but not where. A community page writes "Kẹt xe
kinh khủng, ai biết chuyện gì không?"; an RSS item's feed carries two lines while the
article names the street. The understanding marks them `needs_location`, and they never
reach the map.

The place is often one step away, and the step differs each time:
- in the comments under the post ("ngay cầu Sài Gòn đó")
- in the full article behind a feed's summary
- behind a link the post shares, or a link someone drops in the comments: a news
  article, another Facebook post, later a TikTok video or a Telegram message

Each of these is fetched differently, and new ones will keep coming.

The scrapers can't fetch the extra context up front. A scraper reads a timeline or a feed,
and only the pipeline knows, after understanding an item, that it lacks a place. Fetching
every comment and every link just in case would spend account budget and outlets'
bandwidth on items that don't need it.

Three things make the exchange hard to get right:
- **What can be fetched, and by what, is ingestion's knowledge.** If the pipeline holds a
  table of platforms and link types, every new fetcher means changing the pipeline, and the
  pipeline has to parse platform payloads.
- **The pipeline still has to choose.** Which context is worth its cost for this item: a
  free article fetch, or an account's comment requests?
- **A request can fail for good.** The post was deleted, the link is dead, the comments are
  closed. If the pipeline only notices context when it arrives, it never learns that none
  is coming, and the item waits forever.

## Solution

Context is an open area built from three parts, and each new method is a new resolver:

1. **Resolvers and their catalog.** A **resolver** is an ingestion fetcher that turns a
   **target** into context. A target is a post of a platform, or a URL. Examples:
   - the Facebook resolver takes a Facebook post and returns its comments, or a Facebook
     post URL and returns that post
   - the article resolver takes any web URL and returns the page's main text

   Ingestion publishes the **resolver catalog**: each resolver with the targets it
   accepts (platforms, URL host patterns), what it produces, and what it costs (whether it
   needs an account). A new method is a new resolver plus its catalog entry. The pipeline
   sees it without a code change.
2. **Targets from offers and links.** When ingestion stores an item, its platform module
   records the item's **context offers**: targets the platform knows about ("the comments
   of this post, 14 of them", "the link this post shares"). The pipeline adds the **links**
   it finds in the item's text, and in its contexts' text once they arrive. Each target is
   matched against the catalog, so the pipeline knows which resolvers can fetch it.
3. **The ledger: request, answer, acknowledge.**
   - **Request:** for an unplaced item, the pipeline's policy picks targets and resolvers
     (cheap before costly, enabled resolvers only, caps) and writes **context requests**
     into the **context request ledger**, one per item and resolver.
   - **Answer:** each resolver's context job claims its requests, fetches, stores what it
     finds in the inbox under the item, and gives one answer per request: **resolved**
     (the contexts) or **unresolvable** (each target's reason).
   - **Acknowledge:** the pipeline acknowledges every answer, closing it for good. If
     contexts came, the item is understood again with them. If none came from any of the
     item's requests, the item settles as unplaced.
   - **Follow-up round:** links found in the contexts can start one more round, up to a
     configured depth.

```
ingestion: resolvers ──► resolver catalog (accepts: post of facebook_page | url host *.vnexpress.net | …)
scraper ──► inbox (item + context offers)
pipeline: understand → needs_location
   targets = offers + links in the text ──► match the catalog ──► policy picks
   ──► ledger: request(item, resolver, targets)            (one per item and resolver)
context job (per resolver): claim ◄── ledger
   resolve targets ──► inbox (contexts under the item) ──► ledger: answer(resolved | unresolvable)
pipeline: answers ◄── ledger ──► attach contexts, understand again | (all unresolvable) settle unplaced
   ──► ledger: acknowledge                (links in the contexts → another round, to a max depth)
```

## User Stories

### City information consumer

1. As a city information consumer, I want posts that only say "traffic jam, what's going on?" to appear on the map once their comments say where, so that community reports aren't lost for lack of a street name.
2. As a city information consumer, I want news items whose feed summary has no place to be placed from the full article, so that outlet reports reach the map like posts do.
3. As a city information consumer, I want a post that just shares a link to be placed from what the link says, so that "look at this" posts count.
4. As a city information consumer, I want items that can't be placed to still appear in the city-wide feed, so that unplaced news isn't hidden.
5. As a city information consumer, I want nothing a commenter wrote to be shown to me, so that private people's words stay private.

### Operator: resolvers and the catalog (ingestion)

6. As an operator, I want each way of getting context to be a resolver with its own entry in the resolver catalog, so that adding a new way is adding a resolver, not changing the pipeline.
7. As an operator, I want a resolver's entry to declare the targets it accepts (posts of given platforms, URLs by host pattern), what it produces (comments, an article, a post) and whether it needs an account, so that the pipeline can match and cost a target without knowing the resolver.
8. As an operator, I want the catalog published by ingestion from its own configuration whenever that changes, like the crontab, so that the pipeline always reads what ingestion can really run.
9. As an operator, I want to enable or disable a resolver in configuration, so that a broken or costly resolver can be turned off without code changes.
10. As an operator, I want a URL accepted by several resolvers to list them all, so that the pipeline can choose (a Facebook post URL: the Facebook resolver; any news page: the article resolver).
11. As an operator, I want the most specific host pattern to rank first in a match, so that a Facebook link goes to the Facebook resolver rather than the generic article one.

### Operator: targets (offers and links)

12. As an operator, I want each platform module to declare an item's context offers when the item is stored (kind, target, hint), so that what the platform knows (a post's comments and their count, a shared link) is recorded where it is parsed.
13. As an operator, I want an RSS item to offer its article and a Facebook post to offer its comments and its shared links, so that each source gives what it really has.
14. As an operator, I want offers refreshed with each fetch, like engagement, so that a post that gained comments offers them (replay, which re-reads the first fetch's payload, leaves them as they are).
15. As an operator, I want the pipeline to collect the links in an item's text as targets too, so that a link written in the post, not attached, is used.
16. As an operator, I want links found in an item's contexts (a link in a comment) to become targets of a follow-up round, up to a configured depth (1 by default), so that "xem ở đây: <link>" leads somewhere without endless chains.
17. As an operator, I want a target already requested for an item never requested again for it, so that rounds don't repeat themselves.
18. As an operator, I want links to the item's own source page, tracking parameters and shorteners normalized before matching, so that the same target isn't fetched twice under two URLs.

### Operator: choosing (pipeline)

19. As an operator, I want a context request considered only for items the understanding marks `needs_location`, and never for contexts themselves, so that items with a place cost nothing more.
20. As an operator, I want the pipeline's policy to choose which targets and resolvers to use (cheap ones first, comments only from 3, nothing for items older than 24 h, a daily cap per resolver), so that the budget goes where an answer is likely and fresh.
21. As an operator, I want the policy to use only resolvers it lists, so that a new resolver in the catalog is used once I've reviewed it in the pipeline's settings.
22. As an operator, I want one request per item and resolver, with all the targets for that resolver, so that each resolver gets one batch-friendly question per item.
23. As an operator, I want an item with no matching target (or none the policy picks) to get no request, with the reason recorded, so that I can see why it wasn't asked about.
24. As an operator, I want a target no enabled resolver accepts recorded as such, so that I can see which link types would be worth a new resolver.

### Operator: resolving (ingestion)

25. As an operator, I want one context job per resolver, on its own cron line, so that a broken resolver doesn't stop the others.
26. As an operator, I want a context job to claim a batch of its resolver's oldest open requests, with a claim that expires if its run dies, so that runs are bounded, never overlap, and recover.
27. As an operator, I want a resolver that needs an account to lease one only when its batch has work, so that idle runs cost nothing.
28. As an operator, I want each context stored in the inbox under its item, with the item's source, so that storage, versioning and replay work for it unchanged.
29. As an operator, I want every request to end in one answer, resolved (with its contexts) or unresolvable (with each target's reason: `none`, `gone`, `private`, `unsupported`, `failed`), so that nothing waits in silence.
30. As an operator, I want transient failures retried on later runs and answered unresolvable (`failed`) after 3 attempts, so that a flaky page isn't asked forever.
31. As an operator, I want context jobs to run through the same job runner as sources (lock, lease, timeout, exit codes, fetch runs, alerts), so that I watch and debug them the same way.
32. As an operator, I want `observe-status` to show per resolver the requests by state, the oldest open age, unacknowledged answers and answers over 24 h by outcome and reason, so that a stalled resolver or a stalled pipeline is visible.
33. As an operator, I want an alert when a context job fails 3 runs in a row, so that a broken resolver is noticed.
34. As an operator, I want requests for a resolver with no context job yet to just queue, so that the pipeline can ask before the resolver runs.

### Operator: answers (pipeline)

35. As an operator, I want the pipeline to read the answers it hasn't acknowledged, oldest first, and acknowledge each in the same transaction as acting on it, so that every answer is handled exactly once.
36. As an operator, I want a resolved answer's contexts attached to the item and the item understood again with them, so that the place can come from the context.
37. As an operator, I want an item to settle as unplaced, with the reasons, only when every request of its last round is answered unresolvable and no follow-up round is due, so that one dead link doesn't end the search while another request is still open.
38. As an operator, I want an acknowledged request closed for good, so that ingestion never resolves it again.
39. As an operator, I want the understand task to see contexts as clearly marked material (commenters' unverified words, a linked page, another post), masked like the item, so that the LLM places the item without taking them as facts about the event.
40. As an operator, I want an item's own text to decide its category, status and summary, with contexts used only for places, so that a joking comment or an unrelated link can't change what the item reports.
41. As an operator, I want contexts never to count as sources, nor to enter a story, heat or a view, so that a post's commenters or links can't confirm or amplify it.
42. As an operator, I want a replay from `understand` to use the stored contexts without new requests, so that replays give the same answer without fetching again.
43. As an operator, I want the item's lineage to show its rounds, requests, answers and contexts, so that a pin placed from a comment's link can be traced to it.

### Developer

44. As a developer, I want adding a resolver to be: a module with its accepted targets and its fetch, a catalog entry from configuration, and a policy line in the pipeline, so that new methods follow one recipe.
45. As a developer, I want the resolve mode to be the scraper contract with an input file of requests and an answer line per request, so that writing a resolver is like writing a scraper.
46. As a developer, I want recorded real pages, posts and (local-only) comment output in the corpus for each resolver, so that resolvers are tested on what sites really serve.

## Implementation Decisions

### Targets

- A **target** is either:
  - `{"post": {"platform", "external_id", "url"}}`: something a platform can fetch about
    one of its posts (its comments)
  - `{"url": "<normalized URL>"}`: a page anyone with the right resolver can fetch
- A target names what to fetch, not who fetches it: the catalog decides who can.
- **URL normalization** (one module in each language, tested on the same cases):
  - lower-case the host
  - drop fragments and tracking parameters (`utm_*`, `fbclid`, …)
  - unwrap Facebook's outbound redirect (`l.facebook.com/l.php?u=`)
  - known shorteners left as they are (their resolver follows them)
- Each kind of context a resolver produces is named: `comments`, `article`, `post` (another
  platform post, with its own text). The list grows with resolvers.

### Context offers (ingestion's platform modules)

- A platform module gains `offers(record)`, next to `parse` and `adapt`: a list of
  `{target, produces, hint}` for what the platform knows about the item:

  | Platform | Offers |
  |---|---|
  | `rss` | the item's link (`url`, produces `article`) |
  | `facebook_page`, `facebook_group` | the post (`post`, produces `comments`, hint `{comments: n}`, when n ≥ 1); each attachment link (`url`) |
  | `web` | none (the page is read in full) |

- Offers are stored with the inbox row (`context_offers`, optional in the envelope, default
  empty), refreshed with engagement (they follow the latest fetch, so replay, which re-reads the first fetch's payload, leaves them as they are).
- The platform module becomes the one place that holds each platform's knowledge. The
  scraper program, its timeout and its account need move into it from the job runner's
  table.

### The resolver catalog (ingestion publishes, the pipeline reads)

- A resolver module declares its id, the targets it accepts, what it produces and whether
  it needs an account (and from which platform's pool). Accepted targets are one of:
  - `post` of given platforms
  - `url` whose host matches given patterns (`*.facebook.com`, `fb.watch`; `*` for any
    host), with host exclusions
- `sources.yaml` gains a `context` section: per resolver, enabled, interval, batch size,
  timeout.
- Cron sync, which already turns the registry into the crontab, also writes the catalog
  table `ingest.context_resolvers`, one row per resolver: id, accepts, produces,
  needs_account, enabled, updated at. It writes when the file's hash changes, as for the
  crontab, and adds one cron line per enabled resolver. An invalid section keeps both the
  old catalog and the old lines.
- **Matching** (the pipeline, against the catalog): a target matches every enabled
  resolver that accepts it.
  - `post` targets match by platform.
  - `url` targets match by host pattern, the most specific first. An exact host beats
    `*.host`, which beats `*`.
- First resolvers:

  | Resolver | Accepts | Produces | Account |
  |---|---|---|---|
  | `article` | `url` on any host except social platforms | `article` | no |
  | `facebook` | `post` of `facebook_page` / `facebook_group`; `url` on `*.facebook.com` | `comments` (for a post), `post` (for a post URL) | the Facebook pool |

### Pipeline: choosing (signals)

- **Round 0** runs when an understood item has `needs_location` and isn't a context:
  - targets = the item's offers + the links in its text (normalized, the item's own URL
    left out)
  - each target is matched against the catalog
- **Policy** (reloadable signals settings), an ordered list of resolvers to use, each with
  its conditions:
  - `article`, cap 500/day
  - `facebook` for `comments` only with a hint of at least 3, cap 100/day; for `post`
    URLs, cap 100/day

  Also: no requests for items older than 24 h, and `max_depth` (default 1: one follow-up
  round). A resolver not in the policy is never used, even when the catalog has it.
  Since slice K.4 (docs/specs/categories.md) `groups` lists whose unplaced items may ask
  (news, whats_on, classified when left out); flagged items never ask.
- **Assigning targets:** each target goes to the first resolver in the policy order that
  accepts it and whose conditions hold. Targets are grouped into one request per resolver.
- **Recording:** every target's fate is recorded with the item's round: `requested
  <resolver>`, `no_resolver` (nothing in the catalog accepts it), `not_in_policy`, `cap`,
  `too_old` or `below_hint`. No request at all leaves the item unplaced as now.
- **Follow-up rounds:** when a round's answers bring contexts with links, round n+1 runs
  with those links as targets, within `max_depth`, and minus targets already requested for
  the item.

### The context request ledger (`ingest.context_requests`, replacing the empty `comment_requests`)

- **Request** (one per item version, round and resolver): id, item (`raw_item_id`),
  round, resolver, targets, requested at, state, claimed until, attempts, answered at,
  answer, acknowledged at.
- **States:** `open` → `claimed` → `open` again (a failed attempt) | `answered` →
  `acknowledged`. A claim past its `claimed until` time counts as open.
- **Answer** (JSON, written once):
  - `{"outcome": "resolved", "contexts": [{"produces", "raw_item_id"}…], "targets": [{"target", "result", "reason"}]}`
  - `{"outcome": "unresolvable", "targets": [{"target", "result": "none" | "gone" | "private" | "unsupported" | "failed", "reason"}]}`
- **Interface:**
  - pipeline: `request(item, round, resolver, targets)` (asking twice is a no-op),
    `answers(limit)`, `acknowledge(id)`
  - ingestion: `claim(resolver, batch, until)`, `answer(id, answer)`, `retry(id, error)`
    (the third failure answers unresolvable `failed`)
- **Grants:**
  - The pipeline role may insert requests, read them and the catalog, and update only the
    acknowledgement.
  - The ingestion role may read requests and update claims, attempts and answers.
  - Neither side deletes.

### Ingestion: context jobs and resolvers

- **Job runner:** the shared steps (lock, account lease, scraper run with timeout and exit
  codes, ingest, fetch run, alerts) stay in the job runner. What differs sits behind a Job
  seam with two adapters:
  - **source job:** due check, cursor, next due time, backoff
  - **context job:** claim a batch for one resolver, write the input file, answer or retry
    each request

  A context job leases an account only for a resolver that needs one, and only when it
  claimed work. Its fetch runs and alerts use the subject `context.<resolver>`.
- **Resolve mode:** `--resolve INPUT --output PATH [--credentials PATH]`, otherwise the
  scraper contract (exit codes, budget file, `observe-warning:` lines, timeout, no database
  access). The input has one line per request: id, the item's source id, external id and
  URL, and the targets. The output lines are:
  - `{"item": <raw item>, "request": <id>, "produces": <kind>}`: one context
  - `{"answer": <id>, "targets": [{"target", "result", "reason"}]}`

  An answer line with at least one `found` target gives `resolved`. No `found` and no
  `failed` gives `unresolvable`. A `failed` target, or no answer line, counts as a retry.
- **Contexts in the inbox:** a context gets the item's source id, an `item_kind` from what
  it is (`comment`, `article`, `post`), and `parent_external_id` = the item's external id.
  Its external id is the comment id or the normalized URL. Contexts get offers like any
  item, and the pipeline uses them only for follow-up rounds.
- **The `article` resolver:**
  - HTTP GET with the RSS scraper's user agent and limits
  - shorteners and redirects followed within limits
  - main text extracted, by a library chosen in its slice and tried on recorded pages
    from each outlet
  - capped at 20,000 characters
- **The `facebook` resolver:**
  - a post's top-level comments: up to 50, most relevant first, with reaction counts
  - a Facebook post URL: that post, through the leased account

  Both work with the library at `afe9492` (checked live 2026-11-12).
- **Status and alerts:** per resolver, requests by state, the oldest open age,
  unacknowledged answers, and answers over 24 h by outcome and reason. Alerts on 3 failed
  context runs in a row.

### Pipeline: answers

- **Answer intake** runs with intake. Per answer, in one transaction:
  - **resolved:** attach the contexts to the item (a `pipeline` table of item, context raw
    item, produces, request, round). If the item is past `understand`, not `dead` and still
    `needs_location`, reset it to `canonical` (a replay from understand, reason
    `context`). Items that get several answers at once are reset once.
  - **unresolvable:** record it with the item's round.
  - `acknowledge`.
  - Then check the item's round. If every request is acknowledged, none resolved and no
    follow-up round is due, the item settles: its context outcome becomes `unresolvable`
    with the reasons. It stays unplaced and is published city-wide like any unplaced item.
- **After re-understanding:** an item still `needs_location` whose contexts carried links
  starts the next round, within `max_depth`.
- **Contexts aren't items:** inbox rows with a parent get no item state at intake. They
  are reached only through answers.
- **Understand input:** the item block as now, plus a context block after it:
  - each context labelled by what it is (commenters' unverified words, a linked article,
    a linked post)
  - comments by reactions then time
  - capped (by default 20 comments, 4,000 characters per article or post, 8,000 in all)
  - masked and escaped like the item

  A new prompt version (`understand/4`) says the item's own text decides category, status
  and summary, and contexts may only add or confirm places. Templates (rules) match the
  item's text only.
- **Never published, never counted:** contexts enter no story, heat or view, and
  corroboration counts items only. LLM masking applies; nothing of theirs is published.
- **Lineage:** an item's rounds, requests, answers and contexts are shown with it.

### Adding a method later (the recipe)

1. a resolver module in ingestion (accepted targets, what it produces, its fetch in
   resolve mode), with recordings in the corpus
2. its entry in `sources.yaml`'s `context` section (enabled, interval, batch, timeout)
3. if it brings a new platform's posts as targets, that platform module's `offers`
4. a line in the pipeline's policy to use it (with its caps and conditions)

The ledger, the catalog, the job runner, answer intake and the understand input don't
change.

### Plan

A block of its own in the implementation plan ("Context requests"), after pipeline 2.10,
each slice cutting through ingestion and the pipeline so it is tested end to end:
- **C.1:** the loop with a stand-in resolver:
  - the ledger
  - the catalog
  - URL normalization
  - offers
  - the Job seam
  - targets, matching, policy and round 0
  - answer intake, settling and acknowledgement
  - `understand/4`
  - status and alerts
- **C.2:** the `article` resolver and follow-up rounds.
- **C.3:** the `facebook` resolver: comments and posts by link.

### Built so far (slice C.1)

**Ingestion side:**
- `raw_items.context_offers`, from `offers(record, source)` in the `rss` and
  `facebook_page` modules. Offers are refreshed with each fetch and left alone by replay.
- Link normalization: `observe.ingest.urls` and `pipeline/src/urls.rs`, both on
  `tests/cases/urls.yaml`. That folder is mounted into the Rust test container.
- Resolver declarations: `observe.ingest.resolvers.RESOLVERS`, empty until C.2 and C.3. The
  `context` section of `sources.yaml` is parsed by the registry.
- Cron sync writes one line per enabled resolver
  (`observe-job --sources … --context <resolver>`) and publishes the catalog when its
  block changes. It publishes the catalog first, and leaves the crontab alone if the
  database refuses.
- The context job: `observe.ingest.context_job`, a module of its own that reuses the job
  runner's lock, lease, program run, fetch run, source state and alerts, rather than a
  formal Job seam.
- Resolvers write one generic context item shape (`kind`, `id`, `url`, `title`, `text`,
  `published_at`, `reactions`, no author). One adapter turns it into an envelope under
  the parent.
- `observe-status` lists context requests per resolver.

**Pipeline side:**
- `config/context.yaml` and the `context` tick in the workers, which writes round-0
  requests and takes in answers (`pipeline/src/context.rs`).
- Every target's fate is recorded in `pipeline.context_targets`. An item with nothing to
  ask records one `no_target` row, so it is considered once.
- Attached contexts are kept in `pipeline.item_contexts`, and settled items in
  `pipeline.context_outcomes`.
- Intake skips inbox rows with a parent.
- Understanding gets a `<context>` block after the item and doesn't reuse an LLM answer
  given before the latest context. Places named in the contexts count as named.
  `understand/4` is the prompt that explains the block; the operator switches to it in
  `llm.yaml`.

Decided while building:
- **Context ids:** a context's external id is `context:<parent external id>:<its id>`,
  in its source's id space. An RSS item's own id is its article's URL, so a fetched
  article could otherwise be taken for a new version of the item.
- **Contexts outrank rules and older answers:** an item with contexts is decided neither
  by a rule (rules read the item's text only) nor by a person's answer given before its
  latest context; it goes to the LLM, or to a person.
- **Reconsidered fates:** an item with no target yet (`no_target`: its offers come with
  a later fetch, a post's comments grow), and targets that went nowhere for a reason that
  may change (`no_resolver`, `not_in_policy`, `below_hint`, `cap`), are considered again
  an hour later, while the item is under `max_age_hours`; past it, the item gets
  `too_old` (also with no target at all) and isn't considered again.
- **Acknowledgement and answers:** acknowledgement takes only a request still `answered`,
  and ingestion answers only a request it still holds (`claimed`).
- **Crashed runs:** a run that crashes counts a failed attempt for its requests.
- **Unanswered requests:** a resolver that leaves requests without an answer makes its run
  `partial`.
- **Settling:** an item settles when its round attached no context.
- **Catalog publishing:** cron sync publishes the catalog on every run, after the
  crontab, so a database outage never holds back a schedule change.
- **Facebook links:** a shared Facebook post link is offered as a `post`.
- **Replay log:** a reset for context is logged in `pipeline.replays`.
- **Grants:** ingestion may not insert or delete requests.

**Not yet:**
- real resolvers (C.2: `article`; C.3: `facebook`) and follow-up rounds (C.2)
- the scraper program, timeout and account need moving from the job runner's table into
  the platform modules
- a reloadable policy: `context.yaml` is read at start
- status counts by reason, not only by outcome
- link-normalization parity for non-ASCII paths, international domain names, dot
  segments and an empty `?`: the URL crate encodes these where Python keeps them, and the
  shared cases cover neither (outlets' links are ASCII)


### Built so far (slice C.2)

**The `article` resolver** (`observe/ingest/resolvers/article.py`; enabled in
`sources.yaml`: every 5 minutes, 10 requests, 600 s):
- **Extraction without a library:** the element whose direct `<p>` children hold the most
  text is the body. Scripts, styles, figures and captions, navigation, headers, footers
  and forms are skipped, an unclosed `<p>` ends at the next one, and a final paragraph
  under 40 characters (a byline or source credit) is dropped. The title is og:title, else
  the first visible h1; the time is article:published_time. This gave each outlet's
  article on the recordings (`corpus/articles/`: VnExpress, Tuổi Trẻ, Thanh Niên, Người
  Lao Động, SGGP) with no new dependency.
- **Fetching:** each fetch is cut at 45 s and 5 MB. The charset comes from the header,
  else `<meta charset>`. Hosts that resolve to private, loopback or link-local addresses
  are refused (`unsupported`), redirects included.
- **Errors:** any trouble with one target is that target's result; it never ends the run.
- **Output:** item lines carry their `kind` in the item, not a `produces` field on the
  line.

**Follow-up rounds:**
- Links typed in a round's contexts start the next round, up to `max_depth`. Links only
  in an article's markup (`href`) aren't followed.
- A follow-up waits until the item has been understood with all its contexts
  (`understandings.contexts_through`).
- Its targets that went nowhere for a reason that may change are considered again an
  hour later, as in round 0.
- When no follow-up is due (the last round allowed, or no new link), an item whose
  contexts came but placed nothing settles as `unplaced`.

**Accepted for now:**
- Journalists' names in article text reach the LLM, masked like an item's text but not
  removed.
- A page that renders its comments in HTML could have them taken as the body of a short
  article.

### Built so far (slice C.3)

**The `facebook` resolver** (`observe/ingest/resolvers/facebook.py`): in `sources.yaml`
but switched off (`enabled: false`) until the operator chooses to spend the account
budget; when on, every 15 minutes, 3 requests a run, 600 s.
- **Reading:** the leased `facebook_page` account, through the page scraper's library setup
  (session state, request counter, delay). Since F.4 (`docs/specs/facebook-anonymous.md`):
  logged out first on the `facebook_anon` egress identity; a refusal (exit 3) defers the
  requests left, and the context job runs them again on a `facebook_page` account.
- **Comments:** a `post` target's comments are the post by its id, then up to 50
  top-level comments, read from the library's comment model data (`_data`): id, text,
  creation_time, reaction_count. Never the author.
- **Post links:** a `url` target is a Facebook post link (`/posts/<pfbid or id>`,
  `story_fbid`, `/groups/<g>/posts/<id>`), read as a `post` context. Videos, reels and
  profiles are `unsupported`.
- **Results:**
  - a missing post is `gone`;
  - a post refused to the account is `private`;
  - a photo or video post is `unsupported`;
  - a post's title isn't kept, because the library's title can be a person's name.
- **Stops:** an expired session or a limit ends the run (exit 2 or 3), so the account
  pool marks the account; a spent budget ends it with a warning. The request in hand and
  the later ones are deferred with a `{"defer": id}` line in the resolve-mode output: let
  go for a later run, with no attempt counted.
- **Whole requests only:** a request's lines are written only once it is done, so a stop
  never leaves half a request.
- **Checked live** on one public VTV24 post (2026-11-12, library afe9492): 25 comments and
  the post by its link in 8 account requests. The output is kept as a recording in the
  local corpus (`context/`), and a test replays it through the context job.
- **Packaging:** `observe.ingest.resolvers` is now in `pyproject.toml`'s package list. The
  dev stack had hidden that it was missing, because it mounts the source.

## Testing Decisions

- **A good test** drives a module through its interface and checks what a caller sees:
  - inbox rows and their offers
  - catalog rows
  - ledger rows, answers and acknowledgements
  - item states and settlements, and the request sent to the stand-in Claude
  - fetch runs

  Expected values come from real recorded pages and posts and from hand-checked literals,
  never recomputed the way the code does.
- **Seams (all existing):**
  1. **Ingestion ingest seam** (saved scraper output → inbox rows):
     - offers per platform on the recorded RSS feeds and Facebook timelines
     - offers refreshed with engagement
     - contexts under their item, with their own offers
     - recorded article pages from each outlet give their main text
  2. **Ingestion job runner seam** (fake scraper scripts and a fake clock), the context
     adapter:
     - claims, answers, retries, and `failed` after 3
     - an expired claim claimed again
     - a lease only for resolvers that need one and have work
     - fetch runs, and `skipped_locked`

     The source adapter's existing tests stay as they are.
  3. **Cron sync seam:** the `context` section → catalog rows and cron lines; a disabled
     resolver is in the catalog as disabled with no line; an invalid section keeps both.
  4. **Pipeline stage seam** (the runner on a real Postgres, as in the stage tests):
     - real soak items with stored offers and links in their text, and a catalog → the
       requests per resolver, or each target's recorded reason
     - the most specific resolver chosen
     - a resolver not in the policy unused
     - a resolved answer → contexts attached, the item understood again with them (seen
       in the stand-in Claude's request), acknowledged
     - a link in a context → a round-1 request, and no round 2 at depth 1
     - all unresolvable → the item settled and never asked again
     - contexts never in a story
- **URL normalization** has one shared table of real cases from the corpus (Facebook
  redirects, tracking parameters, outlet URLs), checked by both languages' tests at their
  own seams.
- **The ledger and the catalog** are tested through both sides' seams, not on their own.
- **Prior art:**
  - `pipeline/tests/understand_stage.rs`, `llm_stage.rs` and `assemble_stage.rs`: the stage
    seam with FakeClaude
  - the ingestion job runner and ingest tests with fake scrapers and corpus recordings
  - the normalizer's shared case files: the same cases checked by both sides
  - the corpus manifest, for new recordings

## Out of Scope

- resolvers beyond `article` and `facebook` (TikTok, Telegram, YouTube); the catalog,
  targets and ledger take them without changes
- replies to comments, comment images, and text in photos or videos
- more than `max_depth` rounds, and links inside fetched articles beyond the next round
- context for items that already have a place (for example to refine a pin)
- groups the accounts can't read, and joining groups
- publishing or showing contexts anywhere
- choosing resolvers by learned value (which ones placed items before); the policy is a
  reviewed list for now

## Further Notes

- **Checked live 2026-11-12 (library `afe9492`):** facebook-gql-scraper reads a post's
  comments (about 4 requests per post; 7 of a post's 35 came back, the first page or
  Facebook's "most relevant": C.3 checks paging) and a post by link (4 requests).
- **To measure once live:**
  - targets by match: which resolver, or `no_resolver` (which link hosts would be worth a
    new resolver)
  - answers by outcome and reason
  - items placed per resolver and per round

  These decide the policy's order and caps, and which resolver to build next.
- **Privacy:** comment rows contain private people's words. They stay in the inbox, are
  never published, and their fixtures live only in the local corpus.
