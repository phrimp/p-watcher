# Spec: Source ingestion (sources → inbox)

Status: ready for implementation · 2026-11-06
Terms: see `GLOSSARY.md`. This replaces §4 (Sources) and the `run` command in §15 of
`docs/design-v0.3.md`. The rest of v0.3 (review, places, stories, map) becomes the
pipeline, which gets its own spec later.

## Problem Statement

We want to know everything useful happening in Ho Chi Minh City as soon as it's
published. Useful information is spread over many platforms: Facebook pages and groups,
news sites and their RSS feeds, and later TikTok, YouTube, Telegram and Zalo. Each
platform needs a different tool to read it and has its own format quirks:
- Tuổi Trẻ's dates are US-style, SGGP's dates have no timezone, Thanh Niên's titles are HTML-encoded.
- Facebook sessions expire, and NLĐ sometimes returns an empty feed.

The prototype coordinated everything through loose files and one command-line program,
so a failure in one source affected the others. Login sessions (Facebook) also died
after about a day of unmanaged use. Adding a new platform means touching the whole
codebase, and nothing records which source ran, what it found, or why it failed.

## Solution

**Each source runs as its own isolated cron job, inside the `ingest-cron` container**
(`docs/specs/containers.md`). A job runs the source's scraper
program, which can be any tool in any language. The job's ingest runner then parses
the raw output, adapts it into one standard envelope, and writes it to a Postgres
(PostGIS) inbox table. The job stops there. A separate pipeline, specified later, reads
the inbox.

**Adding a platform** means adding one scraper and one parser/adapter, plus a few lines
in `sources.yaml`. Nothing downstream changes.

**Operations are covered by:**
- **Configuration:** the crontab is generated from `sources.yaml` (in the mounted `config` directory), and editing the YAML on the host is the reload.
- **Account pool:** login accounts are shared through a pool with hourly budgets and session health.
- **Records:** every run is recorded.
- **Replay:** raw payloads are kept for 30 days, so a parser fix can be re-applied to history.

## User Stories

### Operator: sources and configuration

1. As an operator, I want to declare every source in one `sources.yaml` file, so that the list of what we follow is in one reviewable place.
2. As an operator, I want each source entry to name its platform, reference (URL, username or group id), interval, hot interval and whether it's enabled, so that I control each source without touching code.
3. As an operator, I want my edits to `sources.yaml` to take effect automatically, reaching the schedule within a minute (a new source first runs at its next tick after that), so that adding or disabling a source doesn't need a deploy or a restart.
4. As an operator, I want an invalid `sources.yaml` to be rejected with a clear error while the previous crontab keeps running, so that a typo doesn't stop all polling.
5. As an operator, I want disabling a source to remove its cron line and stop its jobs, so that a misbehaving source can be switched off quickly.
6. As an operator, I want the generated crontab section to be clearly marked and managed only by the tool, so that hand-written cron lines on the same machine are never touched.
7. As an operator, I want to add a new source on an existing platform with only a YAML entry, so that following a new Facebook page or RSS feed takes minutes.
8. As an operator, I want to add a new platform by adding one scraper program and one parser/adapter module, so that new platforms don't require changes to jobs, the inbox or the pipeline.

### Operator: running and isolation

9. As an operator, I want every source to run in its own cron job, so that one source failing, hanging or crashing never affects the others.
10. As an operator, I want a job that's still running when its next tick arrives to make the new tick skip, so that runs for the same source never overlap.
11. As an operator, I want jobs to run only when the source is due, so that cron can tick often while each source still polls at its own interval.
12. As an operator, I want a source's interval to shorten to its hot interval while its area is hot, and to go back afterwards, so that busy places get fresher information without editing cron.
13. As an operator, I want a scraper that runs past its time limit to be stopped and the run recorded as failed, so that a stuck tool can't block its source forever.
14. As an operator, I want scrapers to run without database credentials, so that a third-party scraping tool can't read or damage our data.
15. As an operator, I want to use third-party scraping tools in any language as scrapers, so that we can use the best tool for each platform (facebook-gql-scraper, Scrapling, TikTok and Telegram clients).

### Operator: login accounts

16. As an operator, I want platform login accounts kept in one shared account pool, so that several sources on the same platform share accounts safely.
17. As an operator, I want each account to have an hourly request budget that all jobs respect together, so that parallel jobs can't overload one account.
18. As an operator, I want a job that can't get an account within budget to end as "skipped (no account)" rather than "failed", so that budget limits don't look like errors.
19. As an operator, I want an account whose session has expired to be marked dead immediately and never used again until I refresh it, so that we don't keep hitting a flagged session.
20. As an operator, I want an account that fails repeatedly for other reasons to cool down for a while, so that temporary problems don't kill the account.
21. As an operator, I want account credentials (cookie files) to stay on disk in the secrets folder, with only a reference stored in the database, so that secrets aren't copied into tables or backups.
22. As an operator, I want to add an account by dropping a cookie file in and registering it, so that refreshing an expired account is quick.

### Operator: visibility

23. As an operator, I want every job that actually ran to leave a fetch-run record (outcome, times, scraper exit code, items seen, new, versioned and invalid, error), so that I can see what each source did.
24. As an operator, I want one status command that shows each source's last run, last success, consecutive failures and next due time, so that I can find broken sources at a glance.
25. As an operator, I want the status command to show each account's state, requests in the last hour and last success, so that I know when to refresh cookies.
26. As an operator, I want an alert after 3 failed runs in a row for a source, or when an account session expires, so that problems surface without me watching logs.
27. As an operator, I want runs that skip because the source isn't due to leave no record, so that the run log isn't flooded every minute.
28. As an operator, I want items that fail validation to be recorded with the reason and their raw content, so that I can fix the parser or adapter instead of losing data silently.

### Data quality

29. As the pipeline, I want every inbox item to have the same envelope shape regardless of platform, so that I never need to know where an item came from to process it.
30. As the pipeline, I want each item identified by source and external id, so that the same post fetched twice is stored once.
31. As the pipeline, I want a new version when an item's title or text changes, so that updated articles and edited posts can update their story.
32. As the pipeline, I want engagement-only changes (reactions, comments, views) to update the latest version in place, so that busy posts don't create endless versions.
33. As the pipeline, I want every item's publication time in UTC, with a flag when it was estimated from the fetch time, so that time windows and lifetimes are correct.
34. As the pipeline, I want text and titles HTML-unescaped and whitespace-normalized by the adapter, so that platform encoding quirks never reach me.
35. As the pipeline, I want comments to arrive as their own items linked to their parent post, so that I can use them for location without special handling.
36. As the pipeline, I want URLs canonicalized (tracking parameters removed), so that the same article shared with different links matches.
37. As the pipeline, I want author labels only for pages and outlets, never private people's names, so that we don't store personal data we don't need.
38. As the pipeline, I want to find new item versions without writing to the inbox, so that the inbox stays ingestion's alone and I track each version's lifecycle in my own schema.

### Developer

39. As a developer, I want to re-run parser and adapter over stored payloads for a source and time range, so that a parser fix applies to history without fetching again.
40. As a developer, I want raw payloads kept for 30 days and envelopes kept longer, so that replay is possible without storing raw HTML forever.
41. As a developer, I want the envelope defined as a versioned JSON schema, so that an out-of-process adapter in another language can produce valid envelopes later.
42. As a developer, I want each scraper to resume from a cursor stored per source, so that platforms with paging (Facebook, TikTok) fetch only what's new.
43. As a developer, I want scrapers to report outcomes through documented exit codes (ok, session expired, rate limited, error), so that the job can update the account pool and source state without understanding the tool.
44. As a developer, I want to run one source's job by hand with verbose output, so that I can debug a scraper or parser on real data.
45. As a developer, I want to test a parser and adapter on a saved raw sample without network or database, so that each platform's quirks have tests.

## Implementation Decisions

### Modules

- **Source registry**:
  - Loads and validates `sources.yaml`, and answers "what is source X's config".
  - Two fields are for the pipeline only: `trust` (required) and `scope` (`city` or `national`, optional, default `national`).
  - Re-read at the start of every job, with no long-lived process.
  - Invalid YAML fails loudly. The cron-sync module keeps the last good crontab.
- **Cron sync**:
  - Generates one cron line per enabled source inside a marked, tool-managed block of the crontab. The crontab is a file on the `cron-state` volume, run by supercronic. Cron sync replaces it by rename, which makes supercronic (`-inotify`) reload it.
  - The tick is the source's hot interval, or its interval if it has no hot interval.
  - A cron line runs cron sync every minute. It does nothing when the YAML's hash is unchanged, which is how reload works.
  - Next to the crontab it keeps `sources.active.yaml`, the last file it accepted, and job lines read that copy. An invalid edit therefore keeps both the schedule and the jobs running.
  - With an invalid or missing `sources.yaml` and no crontab yet, it installs a crontab holding just the sync line, so fixing the file recovers the schedule.
- **Job runner**: the only module cron calls. For one source, in order:
  1. Read config (from cron, the accepted copy of `sources.yaml`).
  2. Take a per-source file lock. If it's held, end as `skipped_locked`.
  3. Check the source is due. If not, exit with no record.
  4. Lease an account if the platform needs one. While an account is usable but taken (another job holds it or is leasing it), wait for it (up to 3 minutes, polling every 5 seconds), so sources due on the same tick share one account in turn. If none is available after that, or none would be usable even when free (budget spent, cooling, dead), end as `skipped_no_account`.
  5. Run the scraper with a timeout.
  6. Run ingest.
  7. Report the account outcome.
  8. Update source state (next due time, failure counter, cursor).
  9. Write the fetch run.
- **Scraper contract**:
  - An executable invoked with the source reference, the last cursor, a credential file path (when leased) and an output path.
  - It writes raw items (one per line) and the next cursor to the output location, in the scraper output file format below.
  - Exit codes:

    | Code | Meaning |
    |---|---|
    | 0 | ok |
    | 2 | session expired |
    | 3 | rate limited or blocked |
    | 4 | source unavailable (empty or invalid response) |
    | other | error |

  - It receives no database access (the job strips `DATABASE_*` from its environment).
  - Invocation (`observe/ingest/job.py`): `<command> --ref REF --output PATH [--cursor CURSOR] [--credentials PATH] [--options JSON]`. A source whose reference is a list (`threads_search`) gets one `--ref` per entry; a source with `options` (`threads_trending`) gets them as one JSON argument.
  - With a leased account it also gets `OBSERVE_REQUEST_BUDGET` (requests left in the account's hour window) and should write the number of requests it made to the file named by `OBSERVE_REQUESTS_FILE`. A scraper that doesn't is charged its whole budget.
  - A stderr line starting with `observe-warning:` is printed by the job even when the run is `ok`.
  - Timeout: the scraper runs in its own process group; past its limit the group gets SIGTERM, then SIGKILL after 5 s.
- **Scraper output file** (`observe/ingest/scraper_output.py` reads and writes it):
  - JSON Lines, UTF-8, `\n`-separated; blank lines are ignored. Each line is one JSON object, exactly one of:
    - `{"item": <raw item>}`: one raw item, any JSON value in the platform's own format. It is stored verbatim as the envelope's `payload`, so replay can parse it again.
    - `{"cursor": "<string>"}` or `{"cursor": null}`: the next cursor, or clear it. At most one cursor line, anywhere in the file. No cursor line keeps the stored cursor.
  - Scrapers write and flush items as they go. When a scraper is killed or exits non-zero, every complete line is still ingested (`partial`). An unreadable or truncated line becomes an ingest error; the rest of the file is kept.
  - An empty file is valid: no items, cursor unchanged. A missing or non-UTF-8 file, or two cursor lines, fails the whole file.
  - `rss` raw item: `{"xml": "<item>…</item>"}`, the feed's `<item>` element serialized on its own with its namespace declarations (`observe.ingest.platforms.rss.split_feed` builds these from a feed body; a body that isn't RSS raises `FeedError`, which the scraper reports as exit code 4).
  - `facebook_page` raw item: one timeline post as facebook-gql-scraper's `Profile.get_posts()` returns it, without its `author` blocks (the post's and its media posts'); only `id` is required (`observe/ingest/platforms/facebook_page.py`). Since the library's commit `afe9492` (pinned 2026-11-12; `aee8650` since 2026-11-25, which only drops videos' `play_count`) it is the library's pydantic model dumped: `id`, `type` (`post` or `media_post`), `creation_time` epoch seconds, `url`, `title`, `text`, `reaction_count`, `comments_count`, `share_count`, `feedback_id`, `media_posts` (photos and videos, each with its `media`), `attachments` (links, stickers, generic media). Payloads stored before carry `reactions{total, breakdown}` and photos in `attachments`; the parser reads both shapes, so replay works over history. The scraper (`observe/ingest/scrapers/facebook_page.py`) writes the cursor `{"cursor": "<newest creation time, UTC ISO>"}` after a read that reached already-stored posts or the end of the timeline. A post created at or before the cursor is already stored; the read stops after 3 of them in a row (one pinned old post doesn't stop it), so a run pages back only as far as its new posts. Stored posts that came on a page already fetched are still written, refreshing their engagement at no cost. It keeps the library's state (doc ids, the session's `fb_dtsg` token) in a file named by a hash of the cookie file's path and contents, so renewed cookies start a fresh state. It maps `SessionExpiredError` → 2, HTTP 429 / GraphQL rate-limit or block (the library's `RateLimitExceededError` too) / checkpoint → 3, page not found → 4, other library or HTTP errors and unexpected exceptions → 1. Early stops, all exit 0:
    - First run (no stored cursor), any stop: the cursor is set to the newest post read. There is no backfill; the source is followed from now on.
    - Post limit (30) with a stored cursor: the cursor advances to the newest post and an `observe-warning:` line says older unread posts may have been missed. Freshness beats completeness for a live city feed, and more than 30 posts between runs only follows a long outage.
    - Request budget spent with a stored cursor: the cursor is kept and an `observe-warning:` line is printed. Budgets refill hourly, so the next run retries and this can't stick.
    - Request budget spent before any post was read: an `observe-warning:` line and no cursor line. It is not an account error and doesn't fail the run.
  - `threads_user` raw item (`observe/ingest/platforms/threads_post.py`; plan in `docs/research/threads-integration.md`): one Threads thread, read logged out through the vendored scraper (`observe/ingest/vendor/threads_scraper`): the root post and its author's own continuations, each reduced to id, code, link, type, text, time, counts, flags, media URLs, links, a reduced quoted or reposted post, and the author's id and username (to check against the source). Mentions, the people replied to, names and profile pictures are never kept; other Threads platforms will keep no author at all. One thread is one item: its texts joined in order, the root's id, time and counts. A repost reads as the reposted text, without the source's label. The scraper (`observe/ingest/scrapers/threads.py --mode user`) keeps the cursor `{"user_id", "newest"}` as JSON text: the id is looked up from the handle once, so later runs make one request. The stop rules are Facebook's (3 stored threads in a row, pinned ones not counting; a fully new page reads the next, up to 2), and so are the early stops' cursor rules; a first run stopped by the budget keeps the id it found. It maps 401/403/429 or a page for JSON → 3 (after that one request: nothing is retried), an unknown handle or an empty first page → 4, a stale query ("execution error", re-harvest the doc_ids) and any other error → 1. It leases the Threads egress identity (below, "Account pool") and checks its file before sending anything; without a budget from a lease it falls back to 3 requests.
- **Platform modules (parser + adapter)**:
  - One per platform, selected by the source's platform.
  - `parse(raw item)` returns platform records. `adapt(record, source, fetched_at)` returns an envelope (without `payload`, which ingest sets to the raw item) or a skip with a reason. A skip is recorded as an ingest error. A skip marked `nothing_to_read` (a photo-only post) is about an item with nothing for the pipeline, not a broken one.
  - The author label comes from the source's optional `label` in `sources.yaml` (page or outlet name), never from the item.
  - The first two platforms are `rss` and `facebook_page`, which gives the seam two adapters. `threads_user`, `threads_search` and `threads_trending` share one more (`docs/specs/threads.md` for the discovery two). `facebook_group` and `web` (Scrapling) follow.
- **Ingest**:
  - Validates envelopes against the JSON schema.
  - Writes valid ones to the inbox (dedupe, versioning, in-place engagement updates).
  - Records invalid ones in the ingest-error table with the reason and raw content.
  - Returns counts to the job runner.
- **Account pool**:
  - `lease(platform)` returns a lease (account id, credential path, expiry) or "none available".
  - `report(lease, ok | expired | rate_limited | error, requests_used)` updates budgets and health.
  - A platform's scraper names the pool it leases from (`ScraperSpec.account_pool`, default the source's platform). Every Threads platform leases from the `threads` pool, which holds one "account" standing for the egress identity: the host's address, as `/secrets/threads/<label>.json` with `{"egress": "direct"}` (registered with `observe-register-account --platform threads`; a proxy later). Threads is read logged out and limits by address, so this gives every Threads source one hourly budget and lets a block (exit 3) pause all of them, through the same fallback and cooling as Facebook accounts.
  - **Addendum 2026-11-25** (`docs/specs/facebook-anonymous.md`): Facebook is read logged out first, from a `facebook_anon` pool holding the egress identity like `threads`, and a job falls back to a `facebook_page` account only when the anonymous run exits 3 (`ScraperSpec.fallback_pool`). Every attempt is recorded in `ingest.fetch_attempts`. The `facebook` resolver leases the same way. The library pin moves to `aee8650`.
  - Selection uses row locking that skips rows already locked by another job, so concurrent jobs never get the same account. The open lease is re-checked once the row lock is held; a lease past its expiry (a job that died) is released and the account reused.
  - Budget: a fixed one-hour window starting at the first reported request after the previous window ended. An account is usable while its window's requests are below its budget in force: `hourly_budget`, or `fallback_hourly_budget` until `fallback_until`.
  - Fallback budget (optional, typically the budget the account had before it was raised): when Facebook warns the account (`rate_limited`: HTTP 429, GraphQL rate-limit/block error, checkpoint), it stays active on the fallback budget for 1 hour, then returns to `hourly_budget`. A warning while already on the fallback budget cools it for 1 hour, after which it comes back on the fallback budget for another hour.
  - Health: `ok` → active, error count reset. `expired` → `dead` until re-registered. `rate_limited` → the fallback budget as above, or, without one, cooling for 1 hour. `error` → after 3 in a row, cooling for 30 minutes. Exit 4 (source unavailable) reports `ok`; a timeout reports `error`.
- **Replay** (`observe-replay --source ID --since WHEN [--until WHEN]`, `observe/ingest/replay.py`): re-runs parse and adapt over stored payloads for a source and time range, then goes through ingest. Changed content becomes new versions. The same content updates the parser-derived envelope fields in place (`refreshed` in the report when one changed, else `unchanged`), leaving engagement and `fetched_at` alone; an estimated `published_at` keeps its first-fetch time.
  - Each item replays only its latest version, and only if that version's `first_seen_at` is in the range, with the `fetched_at` stored on its row.
  - Takes the job runner's per-source lock and refuses (exit 1) while a job for the source runs. `ingest-cron` and `ops` share the lock folder through the `job-locks` volume (`OBSERVE_LOCK_DIR`).
  - Items whose payload retention already removed are reported as skipped, not as errors. Envelopes the parser now rejects become ingest errors without a run id.
- **Payload retention** (`observe-retention`, `observe/ingest/retention.py`): nulls `payload` on rows whose `first_seen_at` is more than 30 days old, and `raw_content` on ingest errors whose `created_at` is, in batches. Cron sync writes its daily line (`17 3 * * *`) into the managed block. The block hash covers the commands as well as the YAML, so a block from an older version of the tool is rewritten.
- **Status** (`observe-status`, `observe/ingest/status.py`): reads source state, fetch runs and accounts, and prints health. Per source: last run, last success, consecutive failures, next due time, last error, outcome counts and account requests over 24 hours (split by pool, from `ingest.fetch_attempts`). Per platform with a fallback pool, over 24 hours: the first pool's success rate, fallbacks by refusal kind and runs that went straight to the fallback pool (`docs/specs/facebook-anonymous.md`, "Status"). Per account: state, requests in the current hour window out of the budget in force (marked while on the fallback budget), last ok. Context requests per resolver (open, claimed, unacknowledged, oldest open, answers over 24 h) and open alerts.
- **Resolvers and context jobs** (`docs/specs/context-requests.md`): a resolver turns targets (a platform's post, or a URL) into contexts; each declares what it accepts and produces, and cron sync publishes them as the resolver catalog with one cron line per enabled resolver (`context` section of `sources.yaml`). The job runner keeps its shared steps; a Job seam has two adapters, source jobs and context jobs. A context job claims a batch of its resolver's open requests from the ledger, leases an account only when the resolver needs one and has work, runs it in resolve mode (`--resolve INPUT`: an answer line per request), ingests the contexts under their item, and answers or retries each request. Fetch runs and alerts as for sources (subject `context.<resolver>`). Platform modules hold their scraper spec and declare each item's context offers (`offers(record)`).
- **Alerts** (`observe/ingest/alerts.py`, table `ingest.alerts`): 3 failed runs in a row for a source, or an account turning `dead`. The job runner checks after every run, and so does status. A new condition opens one alert row and logs one JSON line to stderr (`{"alert", "subject", "raised_at", "detail"}`). It's not repeated while open, and it's cleared when the condition ends (a successful run, a re-registered account). Push notifications come later.

### Envelope (version 1)

The published JSON schema is `observe/ingest/schemas/envelope.v1.json` (draft 2020-12).
Times are UTC strings ending in `Z`. `content_hash` is SHA-256 over the JSON array
`[title, text]`.

Fields:
- `schema_version`
- `source_id`
- `item_kind`: `post`, `comment` or `article`; a context a resolver fetched has `parent_external_id` set
- `external_id`, which is stable within the source
- `parent_external_id`, for comments and fetched articles
- `url`, canonical
- `title`, `text`
- `published_at` (UTC) and `published_at_estimated` (true or false)
- `author_label`: page or outlet name only; null for private people
- `engagement`: reactions, comments, shares and views, each optional
- `media_urls`
- `context_offers` (optional): what more could be fetched about the item, from its platform module
- `fetched_at`
- `payload`: the raw item as received

### Schema (Postgres with PostGIS enabled; ingestion tables need no geometry)

- **`raw_items`, the inbox**:
  - Columns: id, the envelope fields, `content_hash` (title + text), `version`, `first_seen_at`, and `payload`.
  - No pipeline status: the pipeline only reads the inbox and tracks each version's lifecycle in its own `item_states` table. It finds unprocessed versions by an anti-join over a recent `first_seen_at` window, which an index on (`first_seen_at`, id) supports.
  - Unique on source id + external id + content hash, and on source id + external id + version.
  - A changed hash inserts the next version. The same hash updates engagement and `fetched_at` in place.
  - A retention job nulls `payload` after 30 days and keeps the envelope.
- **`ingest_errors`**: run id, source id, raw content (nulled by retention after 30 days), error reason, created at. An identical error for the same source and raw content is not recorded again; a `nothing_to_read` skip matches on its reason alone, because the raw line changes with engagement. Re-read items still count as invalid in the fetch run.
- **`source_state`**:
  - Columns: source id, next due at, cursor, last run at, last success at, consecutive failures, `hot_until`.
  - The pipeline writes `hot_until` later; the job runner only reads it to choose the interval.
- **`accounts`**:
  - Columns: id, platform, label, credential reference (a file path), state (`active` / `cooling` / `dead`), cooling until, hourly budget, fallback hourly budget and fallback until, hour window start, requests in the current hour window, consecutive errors, last ok at, last error.
- **`account_leases`**: lease id, account id, source id, leased at, expires at, released at.
- **`fetch_runs`**:
  - Columns: id, source id, started at, finished at, scraper exit code, items seen / new / versioned / invalid, error, account requests used (null for runs without an account).
  - Outcome is one of `ok`, `partial`, `failed`, `skipped_locked`, `skipped_no_account`.
- **`alerts`**: kind (`source_failing` / `account_dead`), subject (source id or `platform/label`), raised at, cleared at, detail. At most one open alert per kind and subject.
- **`context_requests`**, the context request ledger: one request per item version, round and resolver (targets, state `open` / `claimed` / `answered` / `acknowledged`, claimed until, attempts, answer, timestamps). The pipeline requests and acknowledges; the context jobs claim, retry and answer (`resolved` with its contexts, or `unresolvable` with each target's reason). Replaces `comment_requests` (empty). `docs/specs/context-requests.md`.
- **`context_resolvers`**, the resolver catalog: one row per resolver (accepted targets, what it produces, account need, enabled), written by cron sync from the `context` section; the pipeline reads it.
- **`raw_items.context_offers`**: the item's context offers from its platform module (`[{target, produces, hint}]`, default empty), refreshed with engagement (replay leaves them, like engagement).

### Behaviour

- **Effective interval:** the hot interval while `hot_until` is in the future, else the normal interval. On success, `next_due_at = the start of the job's minute + effective interval` (ticks are minute-aligned; jobs start some seconds after theirs). On failure, the same, plus backoff: 5 minutes, doubled for each further failure in a row, at most 6 hours. Only `ok` is a success; `partial` and `failed` count as failures. A run that read items but stored none, with at least one item actually invalid (`nothing_to_read` skips don't count), is `failed` with "all N items invalid", whatever the exit code. A `failed` run keeps the stored cursor. A job that dies on an unexpected exception is recorded as `failed` and alerts are still checked. `skipped_no_account` sets the next due time without counting a failure; `skipped_locked` changes nothing. The job creates the source's `source_state` row on its first run.
- **Exit code mapping:**

  | Exit code | Account | Run |
  |---|---|---|
  | 2 | account → dead | failed |
  | 3 | account cools down | failed |
  | 4 | — | `failed`, with the "source unavailable" reason |

  Parsed items are always ingested, even when the exit code isn't 0 or the scraper timed out. That gives a `partial` outcome when at least one item was read, else `failed`. A timed-out run records no exit code.
- **One bad item:** anything wrong with one item (parser or adapter failure, schema violation, a value Postgres refuses) becomes an ingest error and the rest of the run continues. NUL characters are stripped from text and payloads. Database failures not about the item's values (connection lost, disk full, privileges) fail the run.
- **Registering an account** (`observe-register-account --label LABEL --credentials /secrets/facebook/FILE.json --hourly-budget N`, `observe/ingest/register_account.py`, in the `ops` container): adds the account or refreshes the one with that platform and label, state back to `active`, so running it again after replacing expired cookies revives a dead account. `--platform` defaults to `facebook_page`, the only platform with accounts so far. `--fallback-budget N` sets the fallback budget (below `--hourly-budget`); registering again clears an active fallback period.
- **Credential paths:** `credential_ref` must be an absolute path inside the container. The command refuses a path outside `/secrets/facebook/` or a file that isn't readable, non-empty JSON. A relative one already stored fails the job with a clear error.
- **Known limitation, reverted content:** content that changes A → B → A updates the old v1 row in place, because the unique constraint on the content hash forbids a new row for A. B therefore stays the latest version, and the pipeline keeps seeing B until the content changes again. Reverts are rare, so this is accepted.
- **Known limitation, lost post text:** a Facebook format change that loses all post text looks like photo-only posts and won't alert. The 72 h live run must check text yield per page.
- **Ingest runner language:** Python, reusing the prototype's working code (the Facebook direct search and timeline reading, date and HTML fixes). Scrapers may be in any language.
- **Migrations:** one ordered set of SQL migrations in the repo owns every table. The Go server and the pipeline use the same database, but only the pipeline's read views are meant for Go (pipeline spec).
- **Secrets:** cookie files and the Google service account stay in the git-ignored secrets folder on the host, mounted read-only into only the containers that need them. Tables only hold container paths. Writable library state lives on the `scraper-state` volume, not next to the cookies.

## Testing Decisions

- **A good test uses a module's interface and checks results a caller can see:** inbox rows, fetch-run records, exit outcomes, generated crontab text. It never checks internal calls or private helpers. Expected values come from real saved samples and hand-checked literals, not from re-computing them the way the code does.
- **Seams under test** (to confirm with the user before coding):
  1. **Ingest (main seam):** saved raw scraper output for a source → inbox rows and ingest errors, against a real Postgres in the test stack. Covers parsers, adapters, validation, dedupe, versioning, in-place engagement updates, comments with parents, and the per-feed quirks (Tuổi Trẻ dates, SGGP's missing zone, Thanh Niên HTML entities, an empty NLĐ response).
  2. **Job runner:** a fake scraper program (a small script with a chosen exit code and output) plus a fake clock. Covers due and not-due, lock contention, account leasing and budget exhaustion, the exit-code → account and source-state mapping, timeouts and fetch-run records.
  3. **Cron sync:** `sources.yaml` content → the generated crontab block. Covers enabled and disabled sources, tick choice, the managed-block markers, invalid YAML keeping the old block, and no change when the hash matches.
- **Platform samples:** for each platform, saved raw outputs captured from real runs, kept in the test fixtures. The Facebook page timelines and the five RSS feeds from the 2026-11-04 test are the first set.
- **Prior art:** the prototype's pure-module tests (extraction parsing; the event pipeline with a fake geocoder; GeoJSON export; removed, in git history at `d2c4ae5`) show the style: real-looking inputs and asserted outputs only. Postgres-backed tests are new, and need a disposable local database (a container).

## Out of Scope

- **The pipeline:** review and place extraction, geocoding, mentions, stories, hot-area computation (writing `hot_until`), which items get context requests (`docs/specs/context-requests.md`), and the read model. That's a separate spec.
- **The Go data-access server** and its interface for mobile and web.
- **The map page and mobile app.**
- **LLM extraction and ML scoring.**
- **Platforms beyond the first set** (`rss`, `facebook_page`, then `facebook_group`, `web`): TikTok, YouTube, Telegram, Zalo. The design allows them without changes.
- **Out-of-process adapters in other languages.** The envelope's JSON schema is published so they can be added later.
- **Push notifications** (Telegram or Zalo) for alerts.
- **Migrating the prototype's JSONL data:** the prototype's files are test data, not production data.

## Further Notes

- **Why one cron per source:** chosen deliberately for isolation (one source's crash, hang or broken dependency never affects others), at the cost of more cron lines. The fastest-tick-plus-due-check model and cron sync make up for cron's static schedule.
- **Why the job stops at the inbox:** running the pipeline inside each job would mean many copies racing each other (duplicate geocoding calls, conflicting story grouping and hot-area counts). One pipeline worker reads the inbox instead.
- **Platform risk:** reading Facebook with logged-in accounts breaks Facebook's terms, and accounts can be lost at any time (one expired after about a day in testing). The pool's budgets and dead-account handling limit the damage. They don't remove the risk. Prefer RSS and websites whenever a source publishes there too.
- **Personal data:** posts and comments can contain personal data covered by Vietnam's PDPL and Decree 13. Ingestion stores author labels only for pages and outlets, and the 30-day payload retention limits how long raw content is kept.
- **Runtime:** everything runs in containers, including cron and all commands (see `docs/specs/containers.md`). Migrations use dbmate.
