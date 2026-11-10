# Threads scrapers: survey and shortlist

Researched 2026-11-09. Read-only: no third-party code was installed or run. Repo facts come from
the GitHub API (`api.github.com/repos/<owner>/<repo>`, `/commits`, `/issues`) and the raw source
files on that date. Claims about live behaviour (what works logged out, block rates) are the
authors' claims, not ours, unless marked otherwise.

Goal: follow specific public Threads accounts (Vietnamese news outlets, HCMC community accounts)
and maybe keyword/hashtag search, polling every 10–60 minutes, as a scraper that fits the contract
in `docs/specs/ingestion.md` (one process per source, JSON Lines out, cursor, exit codes 0/2/3/4/1,
optional leased cookie file and request budget).

## 1. Official Threads API (Meta)

Base URL `https://graph.threads.com/v1.0/`. Every call needs a Threads **user** access token and
`threads_basic`.

| Need | Endpoint | Permission | Limits | Source |
|---|---|---|---|---|
| Another account's posts | `GET /profile_posts?username=<exact>` | `threads_profile_discovery` | 1,000 requests per user per rolling 24 h; only public profiles with ≥100 followers; with **standard access only @meta, @threads, @instagram, @facebook** can be looked up | [retrieve-posts](https://developers.facebook.com/documentation/threads/retrieve-and-discover-posts/retrieve-posts.md) |
| Another account's profile | `GET /profile_lookup?username=<exact>` | `threads_profile_discovery` | same 1,000 / 24 h, ≥100 followers, same standard-access restriction | [threads-profiles](https://developers.facebook.com/documentation/threads/threads-profiles) |
| Keyword / tag search | `GET /keyword_search?q=…&search_type=TOP\|RECENT&search_mode=KEYWORD\|TAG` | `threads_keyword_search` | 2,200 queries per user per rolling 24 h, shared across apps; empty results don't count; `limit` ≤100 (default 25); `author_username` filter; `since`/`until`; until approved, only the token owner's own posts are searched; "sensitive" keywords return empty | [keyword-search](https://developers.facebook.com/docs/threads/keyword-search) |

Notes:

- `profile_posts` takes `since`, `until`, `limit` in the docs' example requests, but the parameter
  table lists only `access_token` and `username` (unverified whether they work). Pagination is
  cursor-based (`before`/`after`) ([retrieve-and-discover-posts](https://developers.facebook.com/documentation/threads/retrieve-and-discover-posts.md)).
- Fields returned are the usual media fields (`id`, `text`, `timestamp`, `permalink`, `media_type`,
  `username`, `shortcode`, …), but never `owner` (same pages).
- Getting past standard access means Advanced Access through App Review, per permission; Meta
  says Advanced Access may require Business Verification
  ([access levels](https://developers.facebook.com/docs/graph-api/overview/access-levels/),
  [2023 blog](https://developers.facebook.com/blog/post/2023/02/01/developer-platform-requiring-business-verification-for-advanced-access/)).
  The Threads-specific review requirements for these two permissions: **unverified** (no Threads
  page found that states them).
- Reading replies of other accounts' posts: no endpoint found for this (unverified; the reply
  endpoints in the docs are for the token owner's own posts).
- Budget math: following 20 accounts every 30 min = 960 `profile_posts` calls/day, just under
  1,000; every 15 min would need two tokens. Keyword search at 2,200/day allows ~45 keywords
  hourly.

Fit: the only sanctioned route, stable shapes, no blocking. Blocked on App Review, which may never
be granted to a private project; until then it can't read the accounts we want.

## 2. Open-source scrapers

### Summary table

| Project | Lang / license | Last code change | Login | Fetches | How | Status |
|---|---|---|---|---|---|---|
| [omkarcloud/threads-scraper](https://github.com/omkarcloud/threads-scraper) | Python / MIT | 2026-09-21 (later commits README only) | No | user posts/replies/media/reposts, profile, post + replies + parents, keyword search (top/recent), tag search, user search, feed | logged-out GraphQL `POST www.threads.com/graphql/query` with persisted doc_ids, plus SSR JSON in post/tag pages; `curl_cffi` Chrome TLS impersonation | **New, plausible, unproven** |
| [anatolykoptev/go-threads](https://github.com/anatolykoptev/go-threads) | Go / Apache-2.0 (LICENSE file; README badge says MIT) | 2026-10-07 code, 2026-11-07 CI | No for read; IG login for search/write | user, user threads/replies, thread + replies, likers; post search only via a separate browser service | logged-out GraphQL + LSD token + SSR; Instagram private API; optional CDP browser via "go-wowa" | Active, 1 developer, 6 stars |
| [scrapfly/scrapfly-scrapers `threads-scraper`](https://github.com/scrapfly/scrapfly-scrapers/tree/main/threads-scraper) | Python / **NPOSL-3.0** | 2026-11-04 | No | profile + latest posts, post + replies | Scrapfly paid API renders the page; parses `data-sjs` hidden JSON; reply paging via GraphQL | Maintained, but needs paid service |
| [Chuanyin1202/threads-toolkit](https://github.com/Chuanyin1202/threads-toolkit) | TypeScript / Apache-2.0 | 2026-04-10 | Optional (Playwright storageState) | profile, post + replies, search, hashtag | Playwright browser (Apify actor, Crawlee) | Small, Apify-shaped |
| [vdite/threads-scraper](https://github.com/vdite/threads-scraper) | Python / MIT | 2026-10-18 | Optional (manual browser login, cookies saved to file) | one post's nested reply tree | Playwright browser | Narrow (replies only) |
| [data-scrape/threads-scraper](https://github.com/data-scrape/threads-scraper) | Python / MIT | 2026-08-11 (bot "Update cross-links" commits) | No | profile + posts (claimed) | `requests` GET `threads.net/@user`, regex the first JSON script tag | Not credible (see below) |
| [Zeeshanahmad4/Threads-Scraper](https://github.com/Zeeshanahmad4/Threads-Scraper) | Python / no SPDX license | 2026-08-21 (README/uploads) | ? | ? | `src/main.py` imports `scraper.threads_scraper`, which is **not in the repo** | Broken / marketing |
| [KarlYu130/Meta-Threads-Scraper](https://github.com/KarlYu130/Meta-Threads-Scraper) | Python / no SPDX | 2026-01-17 | ? | user posts, replies (README) | variant of the Zeeshanahmad4 tree with the missing module added | Not reviewed in depth |
| [junhoyeo/threads-api](https://github.com/junhoyeo/threads-api) (+ `threads-py`) | TS / MIT | 2023-09-08, **archived** | – | – | private API | Discontinued after a letter from Meta |
| [Danie1/threads-api](https://github.com/Danie1/threads-api) (PyPI `threads-api` 1.2.0, uploaded 2023-07-20) | Python / MIT | 2023-10-01, **archived** | – | – | private API | Dead |
| [threadsjs/threads.js](https://github.com/threadsjs/threads.js) | JS / MIT | 2024-06-18 | – | – | – | Stale |

Rust crates `threads-api` 0.1.2 and `spools` also call the doc_id endpoint
([docs.rs threads-api](https://docs.rs/threads-api/0.1.2/src/threads_api/lib.rs.html),
[docs.rs spools](https://docs.rs/crate/spools/latest/source/src/threads.rs)); maintenance not checked.
Apify Store has many Threads actors, but the ones found are closed-source paid services
(e.g. [curious_coder/threads-scraper](https://apify.com/curious_coder/threads-scraper)), so out of scope.

### omkarcloud/threads-scraper (details)

- Repo created 2026-09-21; code in commits `c48da46508` and `66dd41ba8e` (2026-09-21); later
  commits `d970d8b1b3`, `ca6fa6b589`, `190edf73f5` touch the README only. 8 stars, 2 forks, 0 issues
  ever. Owner is an organization that sells the same API on RapidAPI (README links).
- Shape: a Bottle/cheroot HTTP server (`run.py`, `routes.py`) around a plain package `threads/`
  (`fetch.py`, `queries.py`, `users.py`, `posts.py`, `discovery.py`, `ssr.py`, `parsers.py`),
  with recorded fixtures and `threads/test_parsers.py`. `requirements.txt`: `bottle`, `cheroot`,
  `curl_cffi`, `marshmallow`, `pytest` (unpinned). The `threads/` package imports top-level
  `config` and `scraper_errors` via a `sys.path` insert, so it can be vendored without the server.
- How it fetches (`threads/fetch.py` docstring and code): `POST https://www.threads.com/graphql/query`
  with persisted `doc_id`s and `x-ig-app-id: 238260118697367`,
  `x-logged-out-threads-migrated-request: true`, and a **random** csrftoken/lsd pair (the author
  says neither is validated). Pages `GET https://www.threads.com/@user/post/<code>` and `/tag/<name>`
  are parsed for `data-sjs` JSON where logged-out GraphQL returns null (replies, parent chain, tag
  counts). doc_ids are "harvested from the threads.com JS bundles on 2026-09-21" with re-harvest
  instructions in `threads/queries.py`; a stale id shows as HTTP 200 `{"errors":[{"message":"execution error"}]}`.
- Author's claims (unverified): no login, no proxy, no bot challenge; "30 back-to-back GraphQL
  calls from one IP all answered 200" (2026-09-21); profile tabs return a fixed 25 threads per page;
  post search returns one page only (20 top or ~8 recent), and "recent" relevance is noisy
  (`threads/discovery.py`).
- Errors are typed: `ThreadsBlocked` (401/403/429 or HTML instead of JSON), `ThreadsNotFound`
  (redirect to `/login/` or `?error=invalid_post`), `ThreadsExecutionError`, `ThreadsUpstreamError`,
  `ThreadsBadRequest`. These map cleanly onto our exit codes 3, 4, 1.
- Audit notes: hosts contacted are `www.threads.com` only (media URLs on `*.fbcdn.net` are returned,
  not fetched, unless `/posts/media` is used; unverified that nothing else downloads them). Optional
  `THREADS_PROXY`. No credential storage. `dump_debug` writes raw responses to `$THREADS_DEBUG_DIR`
  only if set. Retries up to 3 times with backoff on blocks, which would spend budget silently; we'd
  want our wrapper to stop on the first block. Swallows `sess.close()` and `OSError` in debug dumps.
  `curl_cffi` ships a prebuilt libcurl-impersonate binary, which is the main supply-chain item.

### anatolykoptev/go-threads (details)

- Created 2026-02-21; recent commits fix rate limiting and SSR parsing (`2c5048467b` 2026-09-28,
  `73bc18606d`/`0c4af05ace` 2026-10-02, `8303908694` 2026-10-07). 44 open issues/PRs, mostly the
  author's own follow-ups (e.g. #66 "logged-out detection for GraphQL", #65 "GetThread via the anon
  proxy context: outerHTML of null on some posts").
- `endpoints.go` doc_ids (e.g. user threads `6232751443445612`) differ from omkarcloud's newer ones;
  unverified which still work.
- Hosts: `www.threads.com`, `i.instagram.com`, `www.instagram.com`, plus a self-hosted "go-wowa"
  browser service if `WowaURL` is set. Config can hold an Instagram username/password and session
  cookies; login mimics the mobile client's password encryption.
- Keyword post search needs go-wowa (a real browser); no anonymous search.
- Depends on the author's own `go-stealth` (bogdanfinn `tls-client`/`utls` stack).
- Fit: Go, single maintainer, coupled to their own infra. Useful as a second reference for doc_ids
  and SSR parsing, not as our runtime.

### Others, briefly

- **Scrapfly**: every request goes through `scrapfly.io` with `SCRAPFLY_KEY` and the paid
  "unblocker"; profile scrape uses `auto_scroll` (headless browser). Its NPOSL-3.0 license is a
  non-profit license. Good reference for the `data-sjs` / `thread_items` parsing and the login
  redirect checks (commit `8311140e7a`, 2026-10-13).
- **threads-toolkit**: needs Playwright + Chromium per run, Apify SDK; author recommends "at least
  5-10 minute intervals" (README). Heavier than we need for 10–60 min polling of a few accounts.
- **vdite**: only scrapes reply trees of a given post; login stores the full cookie jar in
  `threads_cookies.json` next to the script.
- **data-scrape**: regexes the *first* `application/json` script on the profile page and swallows
  every exception (`except Exception: pass` / print); README is an ad for a scraping SaaS, commits
  are automated link updates. Not credible as working code.

## 3. Legal / platform risk

Meta sent the authors of `junhoyeo/threads-api` a notice and the project was discontinued
(README, archived 2023-09-08). Any doc_id-based scraper is outside Meta's terms; the same risk
applies to our Facebook scraper. Logged-out scraping avoids risking a real account, which is a
point in its favour over login-based tools.

## 4. Shortlist

1. **omkarcloud/threads-scraper, vendored `threads/` package at a pinned commit (`190edf73f5`)**,
   wrapped in our own `observe/ingest/scrapers/threads_user.py`.
   - Why: Python, MIT, small (~1.6k lines read), no login or browser, covers user posts and
     keyword/tag search, typed errors that map to our exit codes, fixtures for parser tests.
   - Risks: 7 weeks old, no track record, no issue history, one-shot code drop; doc_ids will go stale
     and we'd re-harvest them ourselves; unpinned deps; `curl_cffi` binary; its retry loop must be
     bypassed or bounded. Search gives one page only (~8 recent posts), so keyword polling catches
     only bursts slower than the poll interval.
   - We would not run its HTTP server; only call `threads.users.get_threads()` /
     `threads.discovery.search_posts()`.
2. **Official Threads API** (`profile_posts`, `keyword_search`): apply for Advanced Access in
   parallel. If granted, it replaces (1) for the accounts it covers; 1,000 profile calls/day
   bounds the account list × poll rate.
3. **go-threads and the Scrapfly scraper as reference only**: second source of doc_ids and SSR
   parsing for when (1) breaks. Not run.

## 5. Minimal test with real data (proposal, not done)

In a throwaway container (per our containers-only rule), with the omkarcloud tree at the pinned
commit copied in after review:

1. Pick 3–5 target handles (e.g. Vietnamese news outlets' Threads accounts; handles to be
   confirmed by hand, none verified here).
2. Call `users.get_threads(handle)` once each from the production egress IP; save raw responses.
   Check: items have stable `id`/`code`, `taken_at` (epoch) for the cursor, full Vietnamese text
   with diacritics, permalink, counts; pinned posts and reposts are recognisable.
3. Call it again with the returned cursor to confirm paging, then `search_posts("TP.HCM", sort="recent")`
   and a hashtag via `search_tag(...)` to see how much a single page returns for Vietnamese queries.
4. Run the 5 handles every 15 minutes for 24 h; record status codes, `ThreadsBlocked` events and
   latency. This answers whether logged-out access holds at our rate from our IP.
5. Save a few raw responses as fixtures for the parser tests of a `threads_post` platform module.

For the official API: create a Meta app with the Threads use case, test `keyword_search` and
`profile_posts` against the token owner's own account and @threads in the Graph API Explorer to
record the response shape, then decide whether to file App Review.

## Follow-up: can omkarcloud/threads-scraper fetch trending news? (2026-11-09)

Read from the source at commit `190edf73f5` (not run):

- There is **no trending-topics endpoint**. The only "trending" pieces in the code are switched off or empty logged out:
  `relatedPosts.trending_threads` "is always null logged out and is not exposed" (`threads/posts.py`, `get_related`),
  and `trend_fbid=None` / `BarcelonaHasCommunityTrendingBadging: False` are fixed query variables (`threads/discovery.py`, `threads/queries.py`).
- The closest thing is **`get_feed(country=...)`**: the logged-out "For you" feed for a country (`specified_country`),
  about 12 threads then about 10 more per page, cursor-paged until `has_next_page` is false (`threads/discovery.py` docstring and `get_feed`).
  With `country="VN"` that is Threads' popular-for-Vietnam stream: popular posts, not a list of trending topics, and not limited to news or HCMC.
- Keyword search with `sort=top` (20 threads, one page) and tag feeds (~20 threads) can stand in for "what's hot about X"
  if we choose X ourselves (e.g. "TP.HCM", "kẹt xe", "ngập").
- Unverified: whether the site shows a trending-topics list to logged-in users, and whether the official API has any trending endpoint (none was listed in the API pages reviewed above).
