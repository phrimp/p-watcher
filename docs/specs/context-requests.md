# Spec: Context requests (more about an item that has no place)

Status: ready for implementation · 2026-11-12
Terms: see `GLOSSARY.md`. Builds on `docs/specs/ingestion.md` (job runner, scraper
contract, inbox) and `docs/specs/pipeline.md` (understand, signals). Replaces the
"comment requests" of `docs/design-v0.3.md`.

## Problem Statement

Many items say something is happening but not where: "Kẹt xe kinh khủng, ai biết chuyện
gì không?" on a community page, or an RSS item whose feed carries a two-line summary
while the article names the street. The understanding marks them `needs_location`, and
they never reach the map.

The place is often one step away:
- in the comments under the post ("ngay cầu Sài Gòn đó")
- in the full article behind the feed's summary, or behind the link a page shared

The scrapers can't fetch that up front. A scraper reads a timeline or a feed, and only
the pipeline knows, after understanding an item, that it lacks a place. Fetching every
post's comments or every article "just in case" would spend Facebook account budget and
outlets' bandwidth on items that don't need it.

Sources differ in what more they can give:
- Facebook posts have comments.
- RSS items and posts that share a link have an article.
- A web page we already read in full has nothing more.

## Solution

When the pipeline understands an item as `needs_location`, it writes a **context request**
into a queue in the `ingest` schema: "fetch more about item X, of kind K". It writes one
request for each kind the item's source can give, and none when the source can give
nothing.

A **context job** in ingestion takes the open requests of its kind on a cron schedule,
like a source. It fetches each one (the comments of that post, the article at that URL)
and stores what it finds in the inbox as items under the parent item, then marks the
request done.

The pipeline's intake sees the new inbox rows. It recognises them as **context** of their
parent, not as items of their own, and sends the parent back through understanding with
its context. The understanding may now name the place, and the item reaches the map.

The loop is asynchronous through the database:

```
scraper ──► inbox ──► pipeline: understand → needs_location
                              signals ──► ingest.context_requests (item, kind)
context job (cron) ◄── open requests of its kind
        fetch the post's comments / the article
        ──► inbox (comment / article items, parent = the item); request done
pipeline intake ──► context attached to the item ──► understand again (with context)
```

Its cost is one context job run, minutes. Nothing is fetched for items that already have a
place.

## User Stories

### City information consumer

1. As a city information consumer, I want posts that only say "traffic jam, what's going on?" to appear on the map once their comments say where, so that community reports aren't lost for lack of a street name.
2. As a city information consumer, I want news items whose feed summary has no place to be placed from the full article, so that outlet reports reach the map like posts do.
3. As a city information consumer, I want nothing a commenter wrote to be shown to me, so that private people's words stay private.

### Operator: what gets requested

4. As an operator, I want a context request written only for items the understanding marks `needs_location`, so that items with a place cost nothing more.
5. As an operator, I want the kinds each platform can give to be a reviewed table in configuration, so that the pipeline never guesses what a source offers.
6. As an operator, I want a source whose platform offers no kind to get no request, so that the queue holds only work that can be done.
7. As an operator, I want comments requested only for posts with at least 3 comments, so that account requests go where an answer is likely.
8. As an operator, I want articles requested only for items with a link to an article page (an RSS item's link, or a post's shared link outside Facebook), so that a post with no link isn't fetched twice.
9. As an operator, I want no request for items older than a configured age (24 h by default), so that the live map doesn't spend budget on yesterday's jam.
10. As an operator, I want at most one request per item and kind, ever, so that an item still without a place after its context doesn't loop.
11. As an operator, I want a daily cap per kind, so that a burst of placeless posts can't use up the Facebook accounts.
12. As an operator, I want each request to record what to fetch (the post's URL or the article's URL), so that the context job needs nothing from the pipeline's tables.

### Operator: fetching

13. As an operator, I want each kind fetched by its own context job on its own cron line, so that a broken comment fetcher doesn't stop articles.
14. As an operator, I want context jobs to run through the same job runner as sources (lock, timeout, exit codes, fetch runs, alerts), so that I watch and debug them the same way.
15. As an operator, I want the comments job to lease a Facebook account from the pool and report its requests against the budget, so that context fetching shares the accounts' limits with the timelines.
16. As an operator, I want the article job to need no account and to identify itself as the RSS scraper does, so that it's a plain polite HTTP fetch.
17. As an operator, I want a context job to take a batch of the oldest open requests per run, so that one run's cost is bounded.
18. As an operator, I want each request to end with an outcome (`found`, `nothing`, `gone`, `failed`), so that I can see how often context helps.
19. As an operator, I want a failed fetch tried again on the next runs, up to 3 attempts, then closed as `failed`, so that a flaky page isn't asked forever.
20. As an operator, I want `observe-status` to show open requests and the oldest open age per kind, and the outcomes over 24 h, so that a stalled context job is visible.
21. As an operator, I want an alert when a context job fails 3 runs in a row, like a source, so that a broken fetcher is noticed.
22. As an operator, I want a kind with no context job yet to just queue, so that the pipeline can write requests before the fetcher exists.

### Operator: using the context

23. As an operator, I want fetched comments and articles stored in the inbox under their parent item, with the parent's source, so that ingestion's storage, versioning and replay work for them unchanged.
24. As an operator, I want the pipeline to treat an inbox row with a parent as context of that parent, never as an item of its own, so that comments never become stories, signals or published text.
25. As an operator, I want an item whose context arrives to be understood again with it, so that the place can come from the context.
26. As an operator, I want the understand task to see the context as clearly marked material (commenters' words, or the article), masked like the item, so that the LLM places the item without treating comments as facts about the event.
27. As an operator, I want an item's own text to decide its category, status and summary, with the context used for the place, so that a joking comment can't change what the item reports.
28. As an operator, I want context never to count as a source for corroboration, so that a post's own commenters can't confirm it.
29. As an operator, I want the context to be part of the item's lineage, so that a pin placed from a comment can be traced to it.
30. As an operator, I want a replay of an item from `understand` to use its stored context, so that replays give the same answer without fetching again.

### Developer

31. As a developer, I want the context scraper contract to be the source scraper contract plus an input file of requests, so that writing a context scraper is like writing a scraper.
32. As a developer, I want recorded real article pages and (local-only) real comment pages in the corpus, so that the fetchers are tested on what the sites really serve.

## Implementation Decisions

### Kinds

| Kind | Offered by platform | Asked when (besides `needs_location`, the age and the cap) | Target | Needs an account |
|---|---|---|---|---|
| `comments` | `facebook_page`, `facebook_group` | `comments_count ≥ 3` | the post's URL | yes (the platform's pool) |
| `article` | `rss`; `facebook_page` and `facebook_group` posts with a shared link | the item has an article link: an RSS item's link, or a post attachment's URL on a host that isn't Facebook | the article's URL | no |

- The platform → kinds table, the age limit, the comment threshold and the daily caps live
  in a pipeline configuration file for signals, reloadable like the other settings files.
- `web` sources offer nothing: their pages are already read in full.

### Queue (`ingest.context_requests`, replacing the empty `comment_requests`)

- Columns: id, `raw_item_id` (the item version asked about), `kind`, `target_url`,
  requested at, attempts, last error, done at, `outcome` (`found` | `nothing` | `gone` |
  `failed`).
- Unique on (`raw_item_id`, `kind`): one request per item version and kind, ever. A later
  version of the same post that still needs a place may ask again.
- Grants: the pipeline role may insert only. The ingestion role may read and update.
  Nobody deletes rows; retention may null old `last_error` text.

### Pipeline: writing requests (signals)

- After understanding, signals checks each understood item with `needs_location`: the
  kinds its source's platform offers, the per-kind condition, the item's age (published
  time, else fetched) and the day's cap (Ho Chi Minh City day, as for the LLM's spend).
- It writes one request per qualifying kind and records the decision either way: written,
  or why not (`no_kind`, `too_old`, `few_comments`, `no_link`, `cap`).
- It never writes for items that are themselves context.

### Ingestion: context jobs

- **Configuration:** a `context` section in `sources.yaml` declares one job per kind: the
  command, interval, batch size, timeout, and the account platform for kinds that need
  one. Cron sync generates one line per enabled context job in the managed block. The
  registry validates the section like sources.
- **Job runner, context mode** (`--context KIND`), in order:
  1. take a per-kind lock (`skipped_locked` if held)
  2. take up to the batch size of open requests of the kind, oldest first, skipping ones
     with attempts exhausted
  3. lease an account when the kind needs one (as for sources, with the same waiting and
     `skipped_no_account`)
  4. write an input file of the requests (request id, target URL, parent source id, parent
     external id) and run the context scraper with it and an output path
  5. ingest its items
  6. close or retry each request
  7. report the account outcome
  8. write the fetch run (subject `context.<kind>`), and check alerts
- **Context scraper contract:** the scraper contract (exit codes, budget file,
  `observe-warning:` lines, timeout, no database access) with `--input PATH` in place of
  `--ref` and `--cursor`. Output lines:
  - `{"item": <raw item>, "request": <id>}`: one comment or article
  - `{"done": <id>, "outcome": "nothing" | "gone"}`: fetched, but no comments or text, or
    the post or page no longer exists

  A request with items is `found`. A request the output doesn't mention counts one failed
  attempt (the run was cut short, or that fetch failed).
- **Ingest:** a context item gets the parent's source id, `item_kind` `comment` or
  `article`, and `parent_external_id` = the parent's external id. Its external id is the
  comment's id, or the article URL. Dedupe, versioning and replay work as for any item.
- **Article scraper:** HTTP GET with the RSS scraper's user agent and limits, the page's
  main text extracted (the extraction library is chosen in its slice, tried on recorded
  pages from each outlet), and the text capped at 20,000 characters.
- **Comments scraper:** a post's top-level comments, up to 50, most relevant first, with
  their reaction counts, through the account. That the Facebook library can do this is
  **not yet verified**: a live probe on one public post comes before its slice.
- **Status and alerts:** per kind, open requests, the oldest open age, and outcomes over
  24 h. Alerts on 3 failed context runs in a row, as for sources.

### Pipeline: using context

- **Intake:** an inbox row with a `parent_external_id` is context. It's attached to the
  parent's latest version in a `pipeline` table (item, context raw item, kind, attached at)
  and gets no item state. A context row whose parent isn't in the pipeline yet waits and is
  attached when the parent arrives.
- **Re-understanding:** an item that gets new context while it is past `understand`, still
  `needs_location`, and not `dead`, is reset to `canonical` (a replay from understand, logged
  with the reason `context`). Items that arrive together are reset once.
- **Understand input:** the item block as now, plus a context block after it:
  - the article text, or the comments by reactions then time
  - capped (by default 20 comments or 4,000 characters)
  - masked and escaped like the item
  - labelled as commenters' unverified words, or as the linked article

  A new prompt version (`understand/3`) says that the item's own text decides category,
  status and summary, and the context may only add or confirm places. Templates (rules)
  still match the item's text only. A rule that decides the item ignores the context, and
  that is fine because a rule that matches already knows the format.
- **Never published, never counted:** context rows enter no story, no heat and no view.
  Corroboration counts items, not context. Scrubbing doesn't apply because nothing of
  theirs is published. The LLM masking does apply.
- **Lineage:** a mention resolved after re-understanding records that the understanding had
  context (its decided_by stays the LLM's or the person's). The item's context rows are
  listed with it in `review show` and lineage queries.

### Plan

- **Pipeline 2.10:** signals writes requests (needs the queue migration and its grants).
- **Ingestion 1.8:** context mode in the job runner, cron lines, status, alerts, and the
  `article` kind's scraper.
- **Ingestion 1.9:** the `comments` kind's scraper, after the live probe.
- **Pipeline 2.14:** context intake, re-understanding, `understand/3`. It can follow 1.8
  without waiting for comments.

## Testing Decisions

- **A good test** drives a module through its public interface and checks what a caller
  sees: inbox rows, request rows and their outcomes, item states, the request sent to the
  stand-in Claude, fetch runs. Expected values come from real recorded pages and posts and
  from hand-checked literals, never recomputed the way the code does.
- **Seams (existing ones, nothing new):**
  1. **Pipeline stage seam** (the runner on a real Postgres, as in the understand, resolve
     and assemble stage tests): real soak items with a given understanding → requests
     written or not, with their reasons. Context rows inserted into the inbox → the parent
     reset and understood again, with the context in the request the stand-in Claude
     receives. Context never in a story.
  2. **Ingestion job runner seam** (fake scraper scripts and a fake clock, as for sources):
     context mode with a fake context scraper replaying recorded output → request outcomes,
     retries and `failed` after 3, account leasing and budget, fetch runs, `skipped_locked`.
  3. **Ingestion ingest seam** (saved scraper output → inbox rows): context items with
     their parent's source and `parent_external_id`; recorded article pages from each
     outlet → extracted text (public corpus); recorded comment output (local corpus only).
  4. **Cron sync seam:** the `context` section → its cron lines; an invalid section keeps
     the old block.
- **Prior art:** `pipeline/tests/understand_stage.rs`, `llm_stage.rs`, `assemble_stage.rs`
  (the stage seam with FakeClaude); `tests/ingest/` job runner and ingest tests with fake
  scrapers and corpus recordings; the corpus manifest for new recordings.

## Out of Scope

- replies to comments, comment images, and text in photos or videos
- following links inside an article, or fetching more than one article per item
- context for items that already have a place (for example to refine a pin)
- groups the accounts can't read, and joining groups
- publishing or showing comments or article text anywhere
- other kinds (Telegram replies, TikTok comments) until those platforms exist; the table
  and the context mode take them without changes

## Further Notes

- **To verify before the comments slice:** whether facebook-gql-scraper fetches a post's
  comments, at what request cost per post, and with which ordering. If it can't, the
  `comments` kind waits for another fetcher and the queue still fills. Its size then shows
  what the kind would be worth.
- **To measure once live:** the share of `needs_location` items with an article link or 3+
  comments, and how many get placed after context. These numbers decide whether the comment
  kind is worth its account budget.
- **Privacy:** comment rows contain private people's words. They stay in the inbox, are
  never published, and their fixtures live only in the local corpus.
