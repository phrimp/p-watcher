# Spec: Context requests (more about an item that has no place)

Status: ready for implementation · 2026-11-12 (revised the same day after the architecture
review: context offers at ingest, the context request ledger with answers and
acknowledgement)
Terms: see `GLOSSARY.md`. Builds on `docs/specs/ingestion.md` (job runner, scraper
contract, platform modules, inbox) and `docs/specs/pipeline.md` (understand, signals).
Replaces the "comment requests" of `docs/design-v0.3.md`.

## Problem Statement

Many items say something is happening but not where. A community page writes "Kẹt xe
kinh khủng, ai biết chuyện gì không?"; an RSS item's feed carries two lines while the
article names the street. The understanding marks them `needs_location`, and they never
reach the map.

The place is often one step away:
- in the comments under the post ("ngay cầu Sài Gòn đó")
- in the full article behind the feed's summary, or behind a link a page shared

The scrapers can't fetch that up front: a scraper reads a timeline or a feed, and only the
pipeline knows, after understanding an item, that it lacks a place. Fetching every post's
comments or every article just in case would spend Facebook account budget and outlets'
bandwidth on items that don't need it.

Two things make the exchange hard to get right:
- **What can be fetched is platform knowledge.** A Facebook post has comments (when its
  comment count says so) and maybe a shared link. An RSS item has its article. A web page
  read in full has nothing more. If the pipeline holds that table, it has to parse Facebook
  engagement and attachments, two steps away from where they are read.
- **A request can fail for good.** The post was deleted, the comments are closed, or the
  article page has no text. If the pipeline only notices context when it arrives, it never
  learns that none is coming. The item waits forever, and nobody can tell "still fetching"
  from "never".

## Solution

1. **Context offers, at ingest.** When ingestion stores an item, its platform module
   records what more could be fetched about it: its **context offers**, each a kind and a
   target ("comments of this post, 14 of them", "the article at this link"). The pipeline
   never needs platform knowledge: it reads the offers stored with the item.
2. **A request through the ledger.** When the understanding marks an item
   `needs_location`, the pipeline chooses among the item's offers by its own policy (age,
   how many comments, daily caps) and writes one **context request** for the item into the
   **context request ledger**.
3. **The platform resolves it.** A context job per platform claims open requests for its
   platform. Its scraper, in resolve mode, works through each request's offers in the
   order the platform prefers (a free article before an account's comment requests). It
   stores what it finds in the inbox as items under the parent, and gives one **answer**
   per request:
   - **resolved**: one or more contexts found (several kinds at once is fine)
   - **unresolvable**: nothing found, with the reason for each offer (`none`, `gone`,
     `private`, `failed`)

   A run cut short leaves the request open for the next run. After 3 failed attempts the
   ledger answers unresolvable on the job's behalf.
4. **The pipeline acknowledges.** The pipeline reads the answers it hasn't acknowledged:
   - **resolved:** it attaches the contexts to the item and understands the item again.
   - **unresolvable:** it settles the item as unplaced, with the reason.

   Either way it acknowledges the answer in the same transaction. The request is closed for
   good and the item is never asked about again.

```
scraper ──► inbox (item + context offers)
pipeline: understand → needs_location ──► ledger: request(item, chosen offers)
context job (cron, per platform): claim ◄── ledger
   scraper --resolve: article, then comments… ──► inbox (context rows under the item)
   ──► ledger: answer(resolved: contexts | unresolvable: reasons)
pipeline: answers ◄── ledger
   resolved → attach contexts, understand again      unresolvable → item settles unplaced
   ──► ledger: acknowledge (closed for good)
```

## User Stories

### City information consumer

1. As a city information consumer, I want posts that only say "traffic jam, what's going on?" to appear on the map once their comments say where, so that community reports aren't lost for lack of a street name.
2. As a city information consumer, I want news items whose feed summary has no place to be placed from the full article, so that outlet reports reach the map like posts do.
3. As a city information consumer, I want items that can't be placed to still appear in the city-wide feed, so that unplaced news isn't hidden.
4. As a city information consumer, I want nothing a commenter wrote to be shown to me, so that private people's words stay private.

### Operator: context offers (ingestion)

5. As an operator, I want each platform module to declare an item's context offers when the item is stored, so that what can be fetched is decided where the platform is understood.
6. As an operator, I want an offer to carry its kind, its target (the post or article URL) and a hint (the comment count), so that the pipeline can choose without reading platform payloads.
7. As an operator, I want an RSS item to offer its article, a Facebook post to offer its comments when it has any, and a post that shares a link outside Facebook to offer that article, so that each source gives what it really has.
8. As an operator, I want a web page read in full to offer nothing, so that no request is written that can't be answered.
9. As an operator, I want offers refreshed when an item's engagement is refreshed, so that a post that gained comments since it was first read offers them.
10. As an operator, I want a replay of a source to recompute its items' offers with the current platform module, so that a fixed or extended module applies to history.

### Operator: requesting (pipeline)

11. As an operator, I want a context request written only for items the understanding marks `needs_location`, so that items with a place cost nothing more.
12. As an operator, I want the pipeline to choose among an item's offers by its own policy (comments only from 3, nothing for items older than 24 h, a daily cap per kind), so that the budget goes where an answer is likely and fresh.
13. As an operator, I want one request per item version, carrying every chosen offer, so that one question ("where is this item?") gets one answer.
14. As an operator, I want an item with no offer (or none the policy chooses) to get no request, with the reason recorded, so that the queue holds only answerable work and I can see why.
15. As an operator, I want an item never asked about twice (one request per item version, closed by its acknowledgement), so that an item without a place after its context doesn't loop.
16. As an operator, I want context items themselves never to be asked about, so that comments don't ask for comments.

### Operator: resolving (ingestion)

17. As an operator, I want one context job per platform, on its own cron line, so that a broken Facebook resolver doesn't stop RSS articles.
18. As an operator, I want a context job to claim a batch of the oldest open requests of its platform, so that one run's cost is bounded and two runs never fetch the same request.
19. As an operator, I want a claim to expire if its run dies, so that a crashed run's requests are claimed again.
20. As an operator, I want the platform's scraper to resolve every kind it offers, in the order it prefers, so that cheap kinds are tried before ones that cost account requests.
21. As an operator, I want a job to lease an account only when its batch includes an offer that needs one, so that article-only batches don't take an account.
22. As an operator, I want each found context stored in the inbox under its parent item, with the parent's source, so that storage, versioning and replay work for it unchanged.
23. As an operator, I want every request to end in one answer, resolved (with its contexts) or unresolvable (with each offer's reason: `none`, `gone`, `private`, `failed`), so that nothing waits in silence.
24. As an operator, I want a request whose offers failed for transient reasons tried again on later runs, and answered unresolvable (`failed`) after 3 attempts, so that a flaky page isn't asked forever.
25. As an operator, I want context jobs to run through the same job runner as sources (lock, lease, timeout, exit codes, fetch runs, alerts), so that I watch and debug them the same way.
26. As an operator, I want `observe-status` to show per platform the open, claimed and unacknowledged requests, the oldest open age, and answers over 24 h by outcome and reason, so that a stalled resolver or a stalled pipeline is visible.
27. As an operator, I want an alert when a context job fails 3 runs in a row, so that a broken resolver is noticed.
28. As an operator, I want a platform with no context job yet to just queue its requests, so that the pipeline can ask before the resolver exists.

### Operator: answers (pipeline)

29. As an operator, I want the pipeline to read the answers it hasn't acknowledged, oldest first, so that every answer is handled once.
30. As an operator, I want a resolved answer's contexts attached to the item and the item understood again with them, so that the place can come from the context.
31. As an operator, I want an unresolvable answer to settle the item as unplaced with the answer's reasons, so that the item moves on to the city-wide feed and I can see why it has no pin.
32. As an operator, I want the pipeline to acknowledge an answer in the same transaction as acting on it, so that an answer is never lost or handled twice.
33. As an operator, I want an acknowledged request closed for good, so that ingestion never resolves it again.
34. As an operator, I want the understand task to see the context as clearly marked material (commenters' unverified words, or the linked article), masked like the item, so that the LLM places the item without treating comments as facts about the event.
35. As an operator, I want an item's own text to decide its category, status and summary, with the context used only for places, so that a joking comment can't change what the item reports.
36. As an operator, I want context never to count as a source for corroboration, nor to enter a story, heat or a view, so that a post's own commenters can't confirm or amplify it.
37. As an operator, I want a replay from `understand` to use the item's stored context without a new request, so that replays give the same answer without fetching again.
38. As an operator, I want the item's lineage to show its request, the answer and the contexts used, so that a pin placed from a comment can be traced to it.

### Developer

39. As a developer, I want the resolve mode to be the scraper contract with an input file of requests and an answer line per request, so that writing a resolver is like writing a scraper.
40. As a developer, I want offers declared by the same platform module that parses the item, so that adding a platform is one module.
41. As a developer, I want recorded real article pages and (local-only) real comment output in the corpus, so that resolvers are tested on what sites really serve.

## Implementation Decisions

### Context offers (ingestion's platform modules)

- A platform module gains `offers(record)`, next to `parse` and `adapt`. It returns the
  item's context offers, each `{kind, target, hint}`:

  | Platform | Offers |
  |---|---|
  | `rss` | `article` → the item's link |
  | `facebook_page`, `facebook_group` | `comments` → the post URL, hint `{comments: n}` when n ≥ 1; `article` → an attachment's URL on a host that isn't Facebook |
  | `web` | none (the page is read in full) |

- Offers are stored with the inbox row, as a JSON list defaulting to empty. They are
  recomputed when ingest refreshes the row's engagement and on replay. They are part of the
  envelope (v1 gains an optional `context_offers` field, defaulting to none).
- Kinds are a closed list that grows with platforms: `comments`, `article`.
- The platform module set becomes the one place that holds each platform's knowledge.
  Today the scraper program, its timeout and its account need sit in the job runner's
  table. They move into the platform module, next to its parser, adapter and offers, so
  the job runner asks the platform module.

### The context request ledger (`ingest.context_requests`, replacing the empty `comment_requests`)

The ledger is one module with two sides. Both are implemented against the same table, and
the table's grants enforce who may do what.

- **Request** (one row per item version): id, item (`raw_item_id`), platform, the chosen
  offers, requested at, state, claimed until, attempts, answered at, answer, acknowledged at.
- **States:** `open` → `claimed` → `open` again (a failed attempt) | `answered` →
  `acknowledged`. A claim past its `claimed until` time counts as open.
- **Answer** (JSON, written once):
  - `{"outcome": "resolved", "contexts": [{"kind", "raw_item_id"}…], "offers": [{"kind", "result", "reason"}]}`
  - `{"outcome": "unresolvable", "offers": [{"kind", "result": "none" | "gone" | "private" | "failed", "reason"}]}`
- **Interface:**
  - pipeline: `request(item, offers)` (unique per item version: asking twice is a no-op),
    `answers(limit)` (answered, not yet acknowledged, oldest first), `acknowledge(id)`.
  - ingestion: `claim(platform, batch, until)` (oldest open first, skip locked),
    `answer(id, answer)`, `retry(id, error)` (attempts + 1; at the third, answers
    unresolvable with `failed` itself).
- **Grants:**
  - The pipeline role may insert requests, read them, and update only `acknowledged_at`
    (and the state that goes with it).
  - The ingestion role may read requests and update claims, attempts and answers.
  - Neither side deletes. Retention may null old error text.

### Pipeline: requesting (signals)

- For each understood item with `needs_location` that isn't itself context, signals reads
  the item's offers and applies its policy, all in a reloadable signals settings file:
  - `comments` only with a hint of at least 3
  - nothing for items older than 24 h (published time, else fetched)
  - a daily cap per kind (Ho Chi Minh City day)
- With at least one offer chosen it calls `request`. Either way it records the decision:
  `requested`, `no_offer`, `too_old`, `few_comments` or `cap`.

### Ingestion: context jobs

- **Configuration:** a `context` section in `sources.yaml` turns on a context job per
  platform: interval, batch size, timeout. Cron sync generates one line per enabled
  platform. The registry validates the section like sources.
- **Job runner:** the shared steps (lock, account lease, scraper run with timeout and exit
  codes, ingest, fetch run, alerts) stay in the job runner. What differs between source
  jobs and context jobs sits behind a Job seam with two adapters:
  - **source job:** due check, cursor, next due time, backoff
  - **context job:** claim a batch, write the input file, answer or retry each request from
    the output

  The context job leases the platform's account only when the batch includes an offer
  that needs one. It records its fetch runs and alerts under the subject
  `context.<platform>`.
- **Resolve mode of a scraper:** `--resolve INPUT --output PATH [--credentials PATH]`,
  otherwise the scraper contract (exit codes, budget file, `observe-warning:` lines,
  timeout, no database access). The input has one line per request: id, the parent's
  source id, external id and URL, and the offers. The output lines are:
  - `{"item": <raw item>, "request": <id>, "kind": <kind>}`: one found context (a comment,
    an article)
  - `{"answer": <id>, "offers": [{"kind", "result", "reason"}]}`: the request is done.
    `result` is `found`, `none`, `gone`, `private` or `failed`.

  A request with an answer line and at least one `found` offer is answered `resolved`, with
  the contexts ingested for it. All offers not found and none `failed` makes it
  `unresolvable`. A `failed` offer, or no answer line (the run was cut short), counts as
  a retry.
- **Shared article resolver:** fetching an article is the same whichever platform offers
  it. It's one ingestion module used by the `rss` and Facebook resolvers:
  - HTTP GET with the RSS scraper's user agent and limits
  - the page's main text extracted, by a library chosen in its slice and tried on recorded
    pages from each outlet
  - capped at 20,000 characters
  - context raw items of kind `article`
- **Comments:** a post's top-level comments, up to 50, most relevant first, with reaction
  counts, through the leased account. That the Facebook library can do this is **not yet
  verified**; a live probe on one public post comes before its slice.
- **Ingest of contexts:** a context gets the parent's source id, `item_kind` `comment` or
  `article`, and `parent_external_id` = the parent's external id. Its external id is the
  comment id or the article URL. Contexts have no offers of their own.
- **Status and alerts:** per platform, requests by state, the oldest open age,
  unacknowledged answers, and answers over 24 h by outcome and reason. Alerts on 3 failed
  context runs in a row.

### Pipeline: answers

- **Answer intake:** it runs with intake, on the same schedule. It reads `answers` and, per
  answer, in one transaction:
  - **resolved:** attach the listed contexts to the item (a `pipeline` table of item,
    context raw item, kind, request). If the item is past `understand`, not `dead`, and
    still `needs_location`, reset it to `canonical` (a replay from understand, logged with
    the reason `context`).
  - **unresolvable:** record the item's context outcome (`unresolvable` with the offers'
    reasons). The item keeps its state and stays unplaced, so it is published city-wide as
    any unplaced item.
  - `acknowledge`.
- **Contexts aren't items:** inbox rows with a parent get no item state at intake. They
  are reached only through answers.
- **Understand input:** the item block as now, plus a context block after it:
  - the article text, or the comments by reactions then time
  - capped (by default 20 comments or 4,000 characters)
  - masked and escaped like the item
  - labelled as commenters' unverified words or as the linked article

  A new prompt version (`understand/3`) says the item's own text decides category, status
  and summary, and the context may only add or confirm places. Templates (rules) match the
  item's text only.
- **Never published, never counted:** contexts enter no story, heat or view, and
  corroboration counts items only. Nothing of theirs is published, so scrubbing doesn't
  apply. LLM masking does.
- **Lineage:** an item's request, answer and attached contexts are shown with it
  (`review show`, lineage queries).

### Plan

- **Ingestion 1.8:**
  - platform modules own their scraper spec and gain offers
  - the envelope's `context_offers`
  - the ledger's ingestion side
  - the Job seam with source and context adapters
  - context cron lines, status and alerts
  - the shared article resolver
  - the `rss` resolver
- **Ingestion 1.9:** the Facebook resolver (comments after the live probe; shared-link
  articles through the shared article resolver).
- **Pipeline 2.10:** signals' request policy (needs the ledger migration and grants).
- **Pipeline 2.14:** answer intake (resolved and unresolvable), context attachment,
  re-understanding, `understand/3`.

## Testing Decisions

- **A good test** drives a module through its interface and checks what a caller sees:
  - inbox rows and their offers
  - ledger rows, answers and acknowledgements
  - item states, and the request sent to the stand-in Claude
  - fetch runs

  Expected values come from real recorded pages and posts and from hand-checked literals,
  never recomputed the way the code does.
- **Seams (all existing):**
  1. **Ingestion ingest seam** (saved scraper output → inbox rows):
     - offers per platform on the recorded RSS feeds and Facebook timelines (an RSS item
       offers its article; a post with comments offers them with the count; a post
       sharing an outlet link offers it; a photo-only post offers what it has)
     - offers refreshed with engagement
     - context rows under their parent
     - recorded article pages from each outlet give their main text
  2. **Ingestion job runner seam** (fake scraper scripts and a fake clock), the context
     adapter:
     - claims, answers, retries, and `failed` after 3
     - an expired claim claimed again
     - a lease only for batches that need it
     - fetch runs, and `skipped_locked`

     The source adapter's existing tests stay as they are.
  3. **Cron sync seam:** the `context` section → its lines; an invalid section keeps the
     old block.
  4. **Pipeline stage seam** (the runner on a real Postgres, as in the understand, resolve
     and assemble stage tests):
     - real soak items with a given understanding and stored offers → a request or the
       recorded reason
     - a resolved answer written into the ledger → contexts attached, the item understood
       again with them (seen in the stand-in Claude's request), acknowledged
     - an unresolvable answer → the item settled and acknowledged, never asked again
     - contexts never in a story
- **The ledger** is tested through both sides' seams above: requests in via the pipeline
  seam, answers in via the job runner seam. It has no tests of its own.
- **Prior art:**
  - `pipeline/tests/understand_stage.rs`, `llm_stage.rs` and `assemble_stage.rs`: the stage
    seam with FakeClaude
  - the ingestion job runner and ingest tests with fake scrapers and corpus recordings
  - the corpus manifest, for new recordings

## Out of Scope

- replies to comments, comment images, and text in photos or videos
- following links inside an article, or more than one article per item
- context for items that already have a place (for example to refine a pin)
- groups the accounts can't read, and joining groups
- publishing or showing comments or article text anywhere
- other kinds (Telegram replies, TikTok comments) until those platforms exist; the offers
  and the ledger take them without changes

## Further Notes

- **To verify before the Facebook resolver:** whether facebook-gql-scraper fetches a post's
  comments, at what request cost per post, and in which order. Until it can, the Facebook
  resolver answers `comments` offers `failed` with "no comment fetcher", which after 3
  attempts closes the request as unresolvable. An alternative is to drop `comments` from
  its offers. The 1.9 slice decides which.
- **To measure once live:**
  - the share of `needs_location` items with an offer the policy chooses
  - answers by outcome and reason
  - how many resolved items get placed

  These decide whether comments are worth their account budget.
- **Privacy:** comment rows contain private people's words. They stay in the inbox, are
  never published, and their fixtures live only in the local corpus.
