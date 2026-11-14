# Threads: current state of the scraper and an integration plan

Researched 2026-11-14. Read-only: no third-party code was installed or run. Repo facts come from
the GitHub API (`api.github.com/repos/<owner>/<repo>`, `/commits`, `/issues`, `/forks`, `/compare`)
and the raw source files at the commits named below. Package facts come from the PyPI JSON API
(`pypi.org/pypi/<name>/json`). Claims about live behaviour (what works logged out, block rates, page
sizes) are the authors' claims, not ours, unless marked otherwise. Nothing was fetched from
threads.com except the handle checks in §B.11, which were plain logged-out page GETs.

Builds on `docs/research/threads-scrapers.md` (2026-11-09), which shortlisted
**omkarcloud/threads-scraper** (vendor its `threads/` package at `190edf73f5`), with the official
API second and go-threads / Scrapfly as reference only. That survey is not repeated here.

Part A rechecks the facts. Part B is the plan, citing our code as `path:line` (at commit `e81837c`,
with the uncommitted `config/sources.yaml` edit left alone).

---

## Part A: what is true today

### A.1 Verdict

The shortlist stands. **omkarcloud/threads-scraper at `190edf73f5`** is still the best base: no
code change upstream, no issues, and no newer credible scraper found. It is still unproven. Its doc_ids
date from 2026-09-21 and nobody has re-harvested them. Only our own live trial (§B.10) can tell us
whether logged-out access works from our IP at our rate. The official API's access rules have not
changed: standard access still can't read the accounts we want.

### A.2 omkarcloud/threads-scraper: activity since 2026-11-09

- **Commits:** none since `190edf73f5` (2026-11-04, README). The only code commits are still
  `c48da46508` and `66dd41ba8e` (2026-09-21). `pushed_at` 2026-11-04; 9 stars (8 on 11-09), 2 forks
  ([commits](https://api.github.com/repos/omkarcloud/threads-scraper/commits), [repo](https://api.github.com/repos/omkarcloud/threads-scraper)).
- **Issues / PRs:** none, ever (`/issues?state=all` and `/pulls?state=all` both empty).
- **doc_ids not re-harvested:** `threads/queries.py` has one commit, `c48da46508`
  ([commits?path=threads/queries.py](https://api.github.com/repos/omkarcloud/threads-scraper/commits?path=threads/queries.py)).
  Its header still says "harvested from the threads.com JS bundles on 2026-09-21"
  ([queries.py:1-2](https://github.com/omkarcloud/threads-scraper/blob/190edf73f5/threads/queries.py#L1-L2)).
  Whether those ids still work today is **unverified**. Seven weeks is long for persisted query ids.
- **Forks:**
  - `alizorlu/threads-scraper` is 3 commits behind and has nothing of its own.
  - [`granitebps/threads-scraper`](https://github.com/granitebps/threads-scraper) is 2 commits
    ahead (`99955e2241` "Add MCP server", `06434c279b` merge; pushed 2026-11-06). Its one change
    to `threads/fetch.py` adds a `deadline(seconds)` context manager (a `contextvars` total time
    budget), a `ThreadsTimeout` error, and makes `_retrying` give up when the backoff would pass
    the deadline. It also pins `curl_cffi==0.16.3` and `marshmallow==4.3.1`
    ([compare](https://api.github.com/repos/omkarcloud/threads-scraper/compare/master...granitebps:threads-scraper:master)).
    It has no doc_id or parser fixes. It is useful only as a reference for bounding the retry loop,
    and our patch in §B.2 is simpler.

### A.3 The `threads/` package, read closely (commit `190edf73f5`)

All links below are `https://github.com/omkarcloud/threads-scraper/blob/190edf73f5/<path>#L<n>`;
only the path and lines are written. The package is 2,724 lines including `test_parsers.py`, the
`marshmallow` request schemas and the cache TTLs, none of which we need.

**Imports and layout.**
- `fetch.py:61-64` puts the repo root on `sys.path` and imports the top-level modules `config` and
  `scraper_errors`.
- `schemas.py:13-16` imports `marshmallow` and the top-level `schema_fields`. It is only for the
  HTTP server's request validation. Nothing else in the package imports it.
- So the runtime set is: `fetch`, `queries`, `users`, `discovery`, `posts`, `ssr`, `parsers`,
  `refs`, plus the two top-level shims.

**Functions we would call.**

| Function | Signature | Requests | Returns |
|---|---|---|---|
| `users.get_threads` | `get_threads(user, cursor=None)` where `user` is `refs.resolve_user(text)` → `{"id", "username"}` (`users.py:112`, `refs.py:81`) | 1 hovercard lookup (`users.py:39-63`, memoised in-process only, 600 s) + 1 tab query (`users.py:90-109`) | `{"user": <compact user>, "thread_count", "threads": [thread], "next_cursor", "has_more"}` (`users.py:103-109`) |
| `discovery.search_posts` | `search_posts(query, sort="top")`; `sort="recent"` sends `recent=1` (`discovery.py:43-48`) | 1 | `{"query", "sort", "thread_count", "threads"}`, no cursor |
| `discovery.search_tag` | `search_tag(tag)` where `tag` is `refs.resolve_tag(text)` → `{"name", "id"}` (`discovery.py:88-120`, `refs.py:125`) | 1 GraphQL + 1 page GET of `/tag/<name>` for the counts, in parallel (`discovery.py:108`), skipped for topic chips (`discovery.py:103`) | `{"tag": {id, name, link, thread_count, recent_thread_count}, "thread_count", "threads"}` |
| `discovery.get_feed` | `get_feed(country="US", cursor=None)` (`discovery.py:123-139`) | 1 (container query first, pagination query with a cursor) | `{"country", "thread_count", "threads", "next_cursor", "has_more"}` |
| `posts.get_replies` | `get_replies(post)` where `post` is a numeric id (`posts.py:88-116`, `refs.py:103`) | 1 page GET of `/t/<code>` (0.7–1 MB per the author, `fetch.py` `PAGE_TIMEOUT` comment), up to 3 on a page without its data (`ssr.py:64-84`) | `{"post", "reply_count", "returned_reply_count", "replies": [thread], "pinned_replies", "self_thread", "has_more", "has_unavailable_replies"}`, about the first 8 replies, no cursor (`posts.py:7-15`) |
| `posts.get_details` | `get_details(post)` (`posts.py:33-36`) | 1 | one post |

Page sizes, as the authors claim:
- profile tabs: 25 threads, whatever `first` asks for (`users.py:11-13`, `users.py:31`);
- post search: one page of 20 "top" or about 8 "recent" threads (`discovery.py:5-7`);
- tag feed: about 20 threads (`discovery.py:10-15`);
- home feed: about 12 threads, then about 10 per page (`discovery.py:16-18`).

**Threads and posts.**
- Every list is made of **threads**: `{"id", "posts": [post…], "parent_post_unavailable_reason"}`
  (`parsers.py:497-508`). `edge_thread` reads every container shape the site sends: profile tabs,
  search, feed and related (`parsers.py:511-522`).
- In the recorded profile-tab fixture (`threads/fixtures/tab_posts.json`, read as JSON, not run),
  a thread is a root post followed by the same author's continuation posts, with `is_reply: true`.
  Six threads contain 15 posts. A news outlet's "headline, then link in a reply" pattern would come
  as one such thread.

**Fields of one post** (`parsers.post`, `parsers.py:409-469`):

| Field | Source | Notes |
|---|---|---|
| `id` | `pk` (string; ids exceed 2^53) | `parsers.py:413` |
| `code` | `code`, or derived from `id` | the shortcode is the id in base64; `refs.py:41-56` converts locally |
| `link` | `https://www.threads.com/@<user>/post/<code>`, or `/t/<code>` without a username | `refs.py:155-158` |
| `type` | `media_type`: 19 text, 1 image, 2 video, 8 carousel, 18 repost | `parsers.py:71`, `:430` |
| `text` | `caption.text`, trimmed | `:431` |
| `language` | `detected_language` | `:432` |
| `published_at` | `taken_at` epoch seconds → ISO UTC `…Z` | `:433`, `:117-125` |
| `stats` | `like_count`, `reply_count` (`direct_reply_count`), `repost_count`, `quote_count`, `share_count` (`reshare_count`) | `:435-441`; no view count |
| reply / pin markers | `is_reply`, `is_pinned_to_profile`, `is_pinned_to_parent` | `:442-445` |
| other flags | `is_edited`, `is_unavailable` + `unavailable_reason` | `:443`, `:449-450` |
| repost / quote | `type == "repost"` with `reposted_post`; `quoted_post`; `embedded_post`; `is_quoted_post_unavailable` | `:454`, `:458-461`; nested posts parsed one level deep (`:425`) |
| `author` | compact user `{id, username, full_name, link, profile_picture, is_verified, is_private}` | `:418`, `:193-209` |
| people in the post | `replied_to_user`, `thread_author`, `mentions` | `:462-466` |
| links in the post | `links` (the `l.threads.com` redirect unwrapped) | `:136-146` |
| `media` | `{type, width, height, image, video, has_audio, accessibility_caption, items[]}`, largest image only; `None` for text posts and repost wrappers | `:293-313` |
| other attachments | `link_preview` `{link, domain, title, description, image, favicon}`, `gif`, `music`, `topic`, `ai_detection_method` | `:336-348` |

The media URLs are `*.fbcdn.net` / `*.cdninstagram.com` links that are returned but not fetched.
Whether they are signed and expiring is **unverified**; Instagram CDN links usually are.

**Cursors and paging.**
- `parsers.page_info` returns `end_cursor` only when `has_next_page` is true (`parsers.py:529-533`).
- On a paged call, a cursor the server can't decode becomes `ThreadsBadRequest(INVALID_CURSOR)`
  (`users.py:93-99`, `discovery.py:129-134`).
- Cursors are opaque and server-side. They are only useful for paging back within one run, not as
  our stored cursor.

**Error classes** (`fetch.py:90-109`, bases in `scraper_errors.py:22-35`):

| Class | Raised when | Retried by `_retrying` |
|---|---|---|
| `ThreadsBlocked(ThreadsUpstreamError, Blocked)` | HTTP 401/403/429 (`fetch.py:249`, `:295`); non-JSON body on GraphQL (`:254-256`); non-HTML page body (`get_page`) | yes, after `_escalate()` (new session, new random tokens) |
| `ThreadsExecutionError(ThreadsUpstreamError)` | HTTP 200 `data: null` with "execution error": transient, **stale doc_id**, or bad cursor | yes, except on paged calls |
| `ThreadsUpstreamError(UpstreamError)` | transport error (`:245`, `:289`), 5xx, any other non-200, unparseable JSON, `data: null` without that message | yes |
| `ThreadsBadRequest(BadRequest)` | HTTP 400 (`:262`); bad cursor | no |
| `ThreadsNotFound(NotFound)` | page 404, redirect to `/login`, `?error=invalid_post`, `/t/` staying on `/t/` (`get_page`); null user (`users.py:53-54`) or null post (`posts.py:28-29`) | no |

**The retry loop.**
- `fetch._retrying` (`fetch.py:174-189`) runs each request up to `config.MAX_RETRIES` times
  (`config.py:19`, value 3). It sleeps `RETRY_BACKOFF * attempt` (2 s, then 4 s, `config.py:20`)
  and re-raises the last error.
- `ssr.load` (`ssr.py:64-84`) wraps `get_page` in another 3 attempts. One `get_replies` can
  therefore send up to 9 page GETs.
- On a block, `_escalate` (`fetch.py:153-159`) only rebuilds the session, because
  `threads_fallback_proxy()` returns `None` (`config.py:33-34`). A blocked request is retried
  twice more from the same IP.
- **How to bound it:** both `MAX_RETRIES` and `RETRY_BACKOFF` are read from the top-level
  `config` module at call time. Our own `config.py` shim with `MAX_RETRIES = 1` makes
  `_retrying` call once, never sleep, and raise. `ssr.PAGE_ATTEMPTS` (`ssr.py:64`) needs a
  one-line patch, or setting it to 1 from our wrapper.

**Hosts contacted.**
- Only `https://www.threads.com`: `POST /graphql/query` (`fetch.py:68-69`, `:244`) and
  `GET /@user/post/<code>`, `/t/<code>`, `/tag/<name>` (`fetch.py:279-313`).
- Redirects are followed on page GETs (`allow_redirects=True`, `fetch.py:288`), so the final host
  is whatever threads.com redirects to. **Unverified** whether it ever leaves `www.threads.com`.
- An optional `THREADS_PROXY` is honoured (`config.py:22`, `fetch.py:132-134`).
- Nothing in the package downloads media.
- Every request carries the constant `x-ig-app-id: 238260118697367` and a random
  `csrftoken`/`lsd` pair. The author claims neither token is validated (`fetch.py` docstring,
  lines 17-24 of the module).

**Error swallowing (against our rule).**
- `fetch.py:147-150`: `_drop_session` does `except Exception: pass` around `sess.close()`.
- `fetch.py:170-171`: `dump_debug` does `except OSError: pass`. It is inert unless
  `THREADS_DEBUG_DIR` is set.
- `ssr.py:53-54`: `prefetched` does `except ValueError: continue`, skipping script blocks that
  aren't JSON. This is deliberate, but silent.
- `fetch.py:245`, `:289` wrap transport errors without `from e`. The message keeps the type and
  text, but the traceback is lost.
- The parsers' `to_int`/`iso_utc` (`parsers.py:84-125`) return `None` on bad values. That is
  normalisation, not swallowing, but a changed upstream type would show up as nulls, not errors.

**Dependencies.**
- `requirements.txt` lists `bottle`, `cheroot`, `curl_cffi`, `marshmallow`, `pytest`, all
  unpinned. The `threads/` runtime needs only **`curl_cffi`**. `marshmallow` is only for
  `schemas.py`, `bottle`/`cheroot` only for the server.
- Current versions on PyPI:
  - `curl_cffi` **0.17.0**, released 2026-10-26. It requires `cffi>=2.1.1` and
    `certifi>=2026.10.19`, Python ≥3.10. It ships `cp310-abi3` manylinux2014 wheels for x86_64
    and aarch64, so it runs on our Python 3.14 image (`Dockerfile:16`).
  - `cffi` 2.1.1, released 2026-08-03 (`cp314` wheels), which needs `pycparser` (3.12, released
    2026-10-22).
  - `certifi` 2026.10.23 is already in `requirements.lock`.
- The [v0.17.0 release notes](https://github.com/lexiforest/curl_cffi/releases/tag/v0.17.0) are
  a security release: brotli bumped to 1.2.1 ("http2shell"), a compromised eMudhra root removed
  via certifi, and 9 new fingerprints.
- `IMPERSONATE = "chrome"` (`fetch.py:70`) means "the newest Chrome target of the installed
  curl_cffi". **Pinning curl_cffi therefore also pins the TLS fingerprint**, and bumping it
  changes what threads.com sees.
- Wheel sha256 values on PyPI (2026-11-14):
  - `curl_cffi-0.17.0-cp310-abi3-manylinux2014_x86_64…whl`: `af0782d5e340b65fd76701630f0284a8f8243d77df5f2637efd09a4b009f4e24`
  - `…manylinux2014_aarch64…whl`: `aa91d26234516ddb9eb97310d5fe1705aa6f677f101d57ffdb76d5f75439506e`
  - `cffi-2.1.1-cp314-cp314-manylinux2014_x86_64…whl`: `b0431303acaea1089ad4b3e9ce4e6518193def1118d4073ca848635ee4ea2e96`
  - `pycparser-3.12-py3-none-any.whl`: `a076f3f489b39b43ed13563a1dafe42447445bec2e294154ec5c57fcdda4c85e`
  - Regenerate these with `uv pip compile --generate-hashes` instead of copying them from here.

**Tests and fixtures.**
- `threads/test_parsers.py` (319 lines) asserts the field mapping against 25 recorded payloads
  captured 2026-09-21 (its docstring).
- It imports `schemas` and the top-level `schema_fields` (lines 19-20), so as-is it can't run
  without the server's modules.
- The fixtures are public accounts (`zuck`, `mosseri`) and search / feed samples of private
  people (e.g. the `search_recent.json` authors).

### A.4 anatolykoptev/go-threads: still a useful reference?

Only partly.
- **Activity:** the last code change is still `8303908694` (2026-10-07). Commits since then are CI
  and docs only (`9a125826f4` … `146e774078`, 2026-11-07 → 11-12). 43 open issues, the newest
  dated 2026-10-07 ([commits](https://api.github.com/repos/anatolykoptev/go-threads/commits),
  [issues](https://api.github.com/repos/anatolykoptev/go-threads/issues)).
- **doc_ids:** `endpoints.go` last changed its ids in `f26bddd9e3` (2026-09-28, search). Its
  user-threads id `6232751443445612` dates from February
  ([endpoints.go@146e774078](https://github.com/anatolykoptev/go-threads/blob/146e774078/endpoints.go#L12-L19)).
  - Its post-search id `28768213336137323` differs from omkarcloud's `28782745134666517`
    (`queries.py:421`).
  - Both are older than anything we would harvest ourselves.
- **So:** keep it as a second reference for the SSR parsing and the logged-out detection logic
  (#66). Don't count on it as a doc_id source. A re-harvest from threads.com's own JS bundles,
  following the recipe in `queries.py:17-21`, is the real fallback.

### A.5 Official Threads API: unchanged

Checked on 2026-11-14 against the Markdown versions of the docs:

| Endpoint | Access | Limits | Source |
|---|---|---|---|
| `GET /profile_posts?username=` | `threads_basic` + `threads_profile_discovery`; standard access only reads @meta, @threads, @instagram, @facebook | public profiles with ≥100 followers; 1,000 requests per user per rolling 24 h | [retrieve-posts.md](https://developers.facebook.com/documentation/threads/retrieve-and-discover-posts/retrieve-posts.md), lines 98-125 |
| `GET /profile_lookup?username=` | same | same | [threads-profiles.md](https://developers.facebook.com/documentation/threads/threads-profiles.md) |
| `GET /keyword_search` | `threads_keyword_search`; until approved, only the token owner's own posts | 2,200 queries per user per rolling 24 h, across apps; empty results free; `limit` ≤100; `search_type` TOP/RECENT, `search_mode` KEYWORD/TAG, `media_type`, `since`/`until`, `author_username` | [keyword-search.md](https://developers.facebook.com/documentation/threads/keyword-search.md) |

- `profile_posts` still lists only `access_token` and `username` as parameters. The example
  request still sends `since`/`until`/`limit`, so whether those work is still unverified.
- The [changelog](https://developers.facebook.com/documentation/threads/changelog.md) has no entry
  after **2026-08-18** (`/debug_token` with an app token). The last relevant entries are older:
  - 2026-01-20: `author_username` filter on keyword search;
  - 2026-03-03: oEmbed without a token. That covers one known post only, not discovery.
  - 2025-11-20: the profile-discovery follower floor lowered from 1,000 to 100.
- Nothing has changed since the 2026-11-09 survey. App Review is still the blocker.

### A.6 Newer scrapers

- A GitHub search for "threads scraper" created after 2026-10-01 (61 hits, sorted by stars) found
  nothing credible for Meta Threads. The top hits are multi-site keyword tools, Instagram comment
  scrapers and forum archivers, all with 3 stars or fewer
  ([search](https://api.github.com/search/repositories?q=threads+scraper+created:%3E2026-10-01&sort=stars&order=desc)).
- A search for repos mentioning "threads.com graphql" pushed after 2026-10-15 returned 0 hits.

---

## Part B: integration plan

### B.1 Shape: three platforms, one scraper program, one platform module

**What our code allows.**
- A source has exactly one `platform` and one `ref` (`observe/ingest/registry.py:53-66`).
- The job runner maps a platform to one scraper program (`observe/ingest/job.py:98-117`).
- `ScraperSpec.command` is a tuple, so it can carry fixed arguments (`job.py:99`).

**Proposal.** Three platforms share one scraper module and one platform module:

| Platform | `ref` | Scraper call | Item author |
|---|---|---|---|
| `threads_user` | a handle (`vnexpress.net`, no `@`) | `users.get_threads` | the outlet (the source) |
| `threads_search` | `recent:<query>`, `top:<query>` or `tag:<name>` | `discovery.search_posts` / `search_tag` | anyone: private people |
| `threads_feed` | a country code (`VN`) | `discovery.get_feed` | anyone: private people |

- Command: `(sys.executable, "-m", "observe.ingest.scrapers.threads", "--mode", "user|search|feed")`.
- Separate platforms rather than a `ref` prefix on one platform, for three reasons:
  - trust and the author label differ;
  - pipeline rules can be scoped per platform (`pipeline/src/rules.rs:66-87`);
  - `observe-status` and alerts then read naturally.
- Search and the feed are optional. Only `threads_user` is needed for the trial.

Code touch points:
- `registry.PLATFORMS` (`observe/ingest/registry.py:16`)
- `job.SCRAPERS` (`observe/ingest/job.py:106-117`). The context-requests spec plans to move this
  table into the platform modules (`docs/specs/context-requests.md:186-188`). It hasn't moved yet,
  so follow whichever is current when the slice starts.
- `platforms._MODULES`, all three names → `observe.ingest.platforms.threads_post`
  (`observe/ingest/platforms/__init__.py:35-38`)
- the comment block in `config/sources.yaml:8` (the user edits that file)

### B.2 Vendoring

**Where.**
- Copy `threads/{__init__,fetch,queries,users,discovery,posts,ssr,parsers,refs}.py` from
  `190edf73f5` into `observe/ingest/vendor/threads_scraper/threads/`.
- Leave out `schemas.py`, `cache_config.py` and the server files.
- Add `LICENSE` (MIT, copyright notice kept) and a `VENDORED.md`. It records the upstream URL, the
  commit, the sha256 of each copied file as fetched, and every patch below with its reason.
- Add `observe.ingest.vendor…` to `[tool.setuptools] packages` (`pyproject.toml:32`).
- The repo is not an installable package, so a git URL pin like facebook-gql-scraper's
  (`pyproject.toml:13`) isn't possible.

**Patches.** Each is small and listed in `VENDORED.md`. Upstream code is otherwise byte-identical,
so a future diff against upstream stays readable.

1. **No `sys.path` insert.** Replace `fetch.py:61-64` with relative imports of our own
   `vendor/threads_scraper/config.py` and `scraper_errors.py`. A top-level module named `config`
   would shadow or be shadowed by anything else on the path.
2. **Our `config.py`:**
   - `MAX_RETRIES = 1`, `RETRY_BACKOFF = 0`;
   - no `THREADS_PROXY` from the environment (proxies only through an explicit, reviewed path
     later, §B.5);
   - `threads_fallback_proxy()` returns `None`.

   With one attempt, `_retrying` (`fetch.py:174-189`) sends once and raises: **stop on the first
   block**, no silent retries spending budget. Also set `ssr.PAGE_ATTEMPTS = 1` (`ssr.py:64`).
3. **Request hook.** One line in each `once()` (`fetch.py:222`, `fetch.py:285`), just before
   sending: `_before_request(kind, url)`. It is a module-level callable that defaults to a no-op.
   The scraper installs one that counts and raises `BudgetSpent` at the budget (as
   `RequestCounter` does for Facebook, `observe/ingest/scrapers/facebook_page.py:101-144`). It
   counts calls, not redirect hops. curl_cffi follows page redirects internally (`fetch.py:288`),
   so a `/t/<code>` → `/@user/post/<code>` hop is one counted call. That's acceptable for logged-out
   use; write it down.
4. **No swallowed errors:**
   - `_drop_session` (`fetch.py:147-150`) logs the `close()` failure to stderr with its type.
   - `dump_debug` (`fetch.py:170-171`) logs the `OSError`. We never set `THREADS_DEBUG_DIR` in
     production; its dumps would hold raw pages.
   - `ssr.prefetched` (`ssr.py:53-54`) counts the skipped blocks; the scraper prints the count as
     an `observe-warning:` when non-zero.
   - Add `from e` at `fetch.py:245` and `:289`.
5. **No thread pool for our calls.** `run_parallel` (`fetch.py:318`) is used only by `search_tag`.
   Either call `search_tag` as-is (2 requests, both counted by the hook, which must then be
   thread-safe), or skip the `/tag/` page entirely by calling the GraphQL part ourselves. We don't
   need the tag's total counts. **Recommended:** a `threads_search` `tag:` ref calls
   `graphql("BarcelonaSearchResultsRefetchableQuery", search_surface="tags", …)` the way
   `discovery.py:97-100` does: 1 request, no SSR page.

The upstream tests can't run as-is (see the tests note in §A.3). Port the parser assertions we rely
on into `tests/ingest/test_threads_vendored_parsers.py`, together with the fixtures of public
accounts only (`tab_posts.json`, `post_*.json`, `profile_*.json`). That way a re-vendor that
changes the mapping fails loudly.

**Dependencies, pinned with hashes.**
- Today `requirements.lock` has exact versions but **no hashes**, generated by `make lock`
  (`Makefile:179-184`).
- `pip install --require-hashes` can't hash the git-pinned facebook-gql-scraper. In pip, one hashed
  requirement turns hash mode on for all of them, which "prevents the combination of hashed
  requirements with … VCS URLs". `--no-require-hashes` (pip 26.2+) relaxes that
  ([pip secure installs](https://pip.pypa.io/en/stable/topics/secure-installs/)).
- **Recommended:**
  - a separate `requirements-threads.lock`, generated in the `lock-tools` stage with
    `uv pip compile --generate-hashes` from a tiny `requirements-threads.in`
    (`curl_cffi==0.17.0`, constrained by `requirements.lock` so `certifi` stays the same);
  - installed in the `deps` stage as its own
    `pip install --no-deps --require-hashes --only-binary :all: -r requirements-threads.lock`,
    next to `Dockerfile:35-36`, followed by `pip check`.
- This keeps the Facebook git pin working and needs no pip-version assumption.
- It is in the same image: curl_cffi is a wheel with a bundled libcurl-impersonate. That is not
  "heavy or conflicting tools" in the sense of `docs/specs/containers.md:91`, so no separate image.
- Bumping curl_cffi is a reviewed change, like the Facebook pin (`pyproject.toml:11-13`), because
  it changes the TLS fingerprint (§A.3).

### B.3 The scraper program: `observe/ingest/scrapers/threads.py`

**CLI**, per the scraper contract (`docs/specs/ingestion.md:130-147`, `observe/ingest/job.py:422-433`):

```
python -m observe.ingest.scrapers.threads --mode user|search|feed --ref REF --output PATH \
    [--cursor CURSOR] [--credentials PATH]
```

**Output.**
- One `{"item": <raw item>}` per **thread**, written and flushed as read
  (`docs/specs/ingestion.md:148-153`, `observe/ingest/scraper_output.py:16-18`).
- The raw item is the vendored parser's thread (`parsers.thread`), passed through
  `threads_post.raw_item()` (§B.6), which drops the fields we don't keep. This mirrors
  `facebook_page.raw_item` (`observe/ingest/platforms/facebook_page.py:71-81`): the payload is the
  library's parsed model, not the wire format. It is stable across doc_id changes, and replay
  re-runs our adapter over it.

**Mode `user`, its cursor and stop rule.**
- Cursor: JSON text `{"user_id": "<numeric>", "newest": "<UTC ISO>"}`.
  - `user_id` saves the hovercard lookup on every run after the first. `_tab` needs only the
    numeric id. Call `users.get_threads({"id": uid, "username": None})`: `lookup` by id
    (`users.py:48-51`) is still one request. So pass the id straight to the tab query through a
    3-line wrapper around `graphql(TAB_QUERIES["threads"], …)` and `parsers.threads_list`
    (`users.py:94-102`). Result: **1 request per run** instead of 2.
  - `newest` works like `facebook_page`'s creation-time cursor
    (`observe/ingest/scrapers/facebook_page.py:20-33`, `:262-266`).
  - Decision for the user: the plain-ISO cursor of Facebook is simpler, at the price of doubling
    requests.
- If the handle is renamed, the stored `user_id` keeps working, and the scraper prints an
  `observe-warning:` when the username in the answer differs from `--ref`.
- Stop rule, as for Facebook (`facebook_page.py:222-233`): read newest first, skip
  `is_pinned_to_profile` posts in the "already stored" count, stop after 3 stored threads in a row
  or at `MAX_THREADS = 25` (one page). Page further (`next_cursor`, at most `MAX_PAGES = 2`) only
  when the whole first page is new and a cursor is stored.
- First run: one page, cursor set, no backfill (`docs/specs/ingestion.md:156`).

**Mode `search`.**
- One request, no paging exists (`discovery.py:5-7`).
- Write every thread. Dedupe and in-place engagement updates in the inbox take care of repeats
  (`docs/specs/ingestion.md:213-214`).
- No cursor line (as RSS, `observe/ingest/scrapers/rss.py:5`).

**Mode `feed`.**
- `get_feed(country)` for the first page, plus at most 1 more page via `next_cursor`.
- No stored cursor: the feed is ranked by popularity, not by time.

**Exit codes.**

| Outcome | Exit | Account outcome (`ingestion.md:236-241`) |
|---|---|---|
| read ended normally, including a post limit or a spent budget | 0 | ok |
| `ThreadsBlocked` (401/403/429, HTML for JSON) | **3** | rate_limited |
| `ThreadsNotFound` (unknown handle: login redirect / null user) | 4 | ok |
| `user` mode, existing user, first page has 0 threads | 4, "empty response" (the contract's "empty or invalid response", `ingestion.md:140`) | ok |
| `ThreadsExecutionError` on a first page | 1, message "doc_id … failed: re-harvest `queries.py`" | error |
| `ThreadsBadRequest` (our stored paging cursor was rejected mid-run) | 1 | error |
| `ThreadsUpstreamError` (transport, 5xx, bad JSON) | 1 | error |
| bad `--cursor` / `OBSERVE_REQUEST_BUDGET` / output not writable | 1 | — |

- Exit 2 is never used: there is no session.
- A shared egress block shows as 3 on every Threads source. With the egress account of §B.4,
  that cools all of them at once.
- "Empty first page" and "all items invalid" are the cases that catch logged-out degradation, for
  example Meta starting to return empty edges. Compare the Facebook "lost post text" limitation
  (`ingestion.md:247`).

**Requests.**
- Count through the hook (§B.2) and stop before going over `OBSERVE_REQUEST_BUDGET`.
- Without a lease, no budget is passed (`observe/ingest/job.py:447-450`), so the program falls
  back to a `DEFAULT_BUDGET` of 3.
- Always write `OBSERVE_REQUESTS_FILE` when it is set (as `facebook_page.py:340-348`).
- Space requests within a run by a jittered 2 s (`facebook_page.py:140-142`). In practice runs
  make 1–3 requests.

**Timeout.** `ScraperSpec(timeout_seconds=60)`. One GraphQL call has a 30 s timeout
(`fetch.py:76`), and there are no retries.

### B.4 Accounts: an "egress identity" in the pool (recommended)

Logged out, there is no login account, so `needs_account=False` would work as-is. The rss scraper
is the precedent (`observe/ingest/job.py:107-111`). But what Threads limits is presumably the
**IP**, and every Threads source shares one IP. Without the pool:
- each source backs off on its own (5 min, doubling, `ingestion.md:233`);
- after a block, the other 19 sources keep sending, once each, into the block;
- nothing caps the hourly total across sources.

**Recommendation:** use the pool, with an account that stands for the egress identity.
- `needs_account=True` for the three Threads platforms.
- Register one account with `observe-register-account --platform threads --label egress-default --credentials /secrets/threads/egress-default.json --hourly-budget 60 --fallback-budget 30`.
  - The credential file is a small JSON `{"egress": "direct"}`. Later it can name a proxy
    (§B.5): the "account" is then the exit.
  - Needs `CREDENTIAL_FOLDERS["threads"] = "threads"`
    (`observe/ingest/register_account.py:30`) and a `/secrets/threads/` mount for `ingest-cron`
    and `ops`.
- How the pool then behaves:
  - leases serialise the Threads jobs (`ingestion.md:124`, `observe/ingest/job.py:89`);
  - the hourly budget caps the IP's total;
  - exit 3 moves the account to the fallback budget, or cools it for an hour
    (`ingestion.md:175-176`), which pauses **every** Threads source after the first block;
  - status shows requests per hour (`ingestion.md:182`).
- Platform keying: `accounts.lease(conn, platform, …)` is per platform
  (`observe/ingest/accounts.py:109-148`). For the three platforms to share one egress account,
  either:
  - register the same account under all three platforms, which gives three rows and three
    separate budgets: wrong;
  - or add a small `account_platform` to `ScraperSpec` (default: the source's platform) so all
    three lease from the `threads` pool (built as `ScraperSpec.account_pool`). Resolvers already have exactly this field
    (`observe/ingest/resolvers/__init__.py:49`). **Recommended.**
- The scraper ignores the credential file's content until proxies exist. It must still read and
  check it, failing with exit 1 on a bad file, not silently.

The alternative, no pool, is simpler, but a block costs as many requests as there are sources.
This is a decision for the user.

### B.5 Proxies (not now)

- None for the trial: the author claims none are needed (`config.py:6-9`), and we want to measure
  our own IP.
- If the trial blocks, the step after that is one pool account per exit, each credential file
  naming a proxy URL. The scraper hands it to the vendored session (`fetch.py:132-134`) through
  our `config.threads_proxy()`. That is the only way a proxy enters, so nothing comes from stray
  environment variables.

### B.6 Platform module: `observe/ingest/platforms/threads_post.py`

One module for all three platforms, with `parse` / `adapt` / `offers` as in
`observe/ingest/platforms/__init__.py:1-10`.

**`raw_item(thread, platform)`**, used by the scraper. It keeps:
- `id`;
- for each post: `id`, `code`, `link`, `type`, `text`, `language`, `published_at`, `stats`,
  `is_reply`, `is_pinned_to_profile`, `is_edited`, `is_unavailable`;
- `media` URLs, `link_preview.link` / `title`, `links`;
- `quoted_post` / `reposted_post` reduced to `{id, code, link, text, published_at}` (no author);
- for `threads_user` only: `author.username` and `author.id`, to check them against the source.

It drops `mentions`, `replied_to_user`, `thread_author`, `stickers`, `music`, `gif`, profile
pictures and full names. For `threads_search` / `threads_feed`, `author` is dropped entirely: those
are private people (`ingestion.md:37`, `:92`, `:278`).

**`parse`.**
- Requires `id` and at least one post. Raises `ParseError` on wrong types (as
  `facebook_page.parse`, `observe/ingest/platforms/facebook_page.py:84-115`).
- Returns one record per thread:
  - root post id and code;
  - text: the posts' texts joined with `\n\n`, in order, keeping only continuation posts by the
    root's author (the scraper filtered them when the author was still known);
  - `published_at` of the root;
  - engagement from the root;
  - media and links from all posts.

**`adapt`** → envelope v1 (`docs/specs/ingestion.md:186-206`,
`observe/ingest/schemas/envelope.v1.json`):

| Envelope field | Value |
|---|---|
| `item_kind` | `post` |
| `external_id` | root post's numeric id (string) |
| `url` | `https://www.threads.com/@<handle>/post/<code>`, or `https://www.threads.com/t/<code>` for search/feed (no username kept) |
| `title` | null |
| `text` | joined text, `collapse_whitespace` (`observe/ingest/normalize.py:39-43`); a repost wrapper takes the reposted post's text; a quote appends nothing, the quoted text stays only in the payload |
| `published_at` | root `published_at` (already UTC `Z`); estimated = fetch time if missing |
| `author_label` | `threads_user`: `source.label`, only when the root author's username equals the source's ref (a repost from someone else: label null); search/feed: null |
| `engagement` | `reactions` ← `like_count`, `comments` ← `reply_count`, `shares` ← `repost_count + quote_count + share_count`; leave out unknowns |
| `media_urls` | images and video URLs that pass `media_url_ok` (`normalize.py:46-48`) |

- No text, e.g. an image-only post: `Skip(…, nothing_to_read=True)`, as Facebook does at
  `facebook_page.py:148-150`.
- An `is_unavailable` root: `Skip` with the reason.

**`offers(record, source)`**, per `docs/specs/context-requests.md:173-188`:
- `{"post": {"platform": source.platform, "external_id", "url"}}` producing `comments`, with hint
  `{"comments": n}` when `reply_count ≥ 1`;
- each outbound link (`links`, `link_preview.link`) as a `url` target, `produces` `article`, or
  `post` when it is a threads.com post link. The decision mirrors `facebook_page.offers`
  (`facebook_page.py:118-132`).

**URL changes outside the module**, needed by any Threads link anywhere:
- `observe/ingest/urls.py:19-20` and `pipeline/src/urls.rs:16-22`: unwrap `l.threads.com/?u=`
  (and `l.threads.net`), and fold `threads.net` into `www.threads.com`. Add cases to the shared
  `tests/cases/urls.yaml`.
- `observe/ingest/resolvers/__init__.py:68-69`: add `threads.com`, `*.threads.com`, `threads.net`,
  `*.threads.net` to `_SOCIAL`. Otherwise the `article` resolver accepts Threads links and fetches
  login walls.
- `pipeline/src/context.rs:231-235`: a threads.com post link found in text is a `post` target, not
  an `article`.

### B.7 Source config (examples; the user edits `config/sources.yaml`)

All of these start `enabled: false` until the trial passes. The handles are placeholders, see §B.11.

```yaml
  # Threads (logged out, vendored omkarcloud/threads-scraper; docs/research/threads-integration.md)
  - id: threads.vnexpress
    label: VnExpress
    platform: threads_user
    ref: <handle to confirm>          # e.g. the outlet's verified Threads handle, no '@'
    interval_minutes: 15
    hot_interval_minutes: 10
    enabled: false
    trust: outlet

  - id: threads.search.tphcm-recent
    platform: threads_search
    ref: "recent:TP.HCM"
    interval_minutes: 30
    enabled: false
    trust: community
    scope: city

  - id: threads.tag.saigon
    platform: threads_search
    ref: "tag:saigon"
    interval_minutes: 60
    enabled: false
    trust: community
    scope: city

  - id: threads.feed.vn
    platform: threads_feed
    ref: VN
    interval_minutes: 60
    enabled: false
    trust: unknown
```

- Search and feed sources have no `label`: their authors are private.
- `recent:` search returns about 8 threads (`discovery.py:5-7`). At a 30-minute poll it catches
  only topics slower than 8 posts per 30 minutes. That is the author's claim; measure it in the
  trial.
- **Budget math** with the egress account (1 request per user run; 1 per search; 1–2 per feed):
  - 20 handles at 15 min = 80 requests/h;
  - 5 searches at 30 min = 10 requests/h;
  - 1 feed per hour = 2 requests/h;
  - total about 92/h, about 2,200/day.

  Whether threads.com tolerates that from one IP is exactly what the trial measures. Start at
  5 handles.

### B.8 Comments (replies) resolver: worth it later, not first

- What it would give: `posts.get_replies` returns about the first 8 direct replies of a post, logged
  out (`posts.py:88-116`).
- What it costs: one page GET of 0.7–1 MB per post (`fetch.py:76-77`), no paging (`posts.py:13-15`).
- Comments place items on Facebook (`docs/specs/implementation-plan.md:194`). For news outlets'
  Threads posts, replies are likely to be reactions, not locations: **unverified**, so check it on
  trial data first.
- If built, it is a `threads` resolver (`observe/ingest/resolvers/__init__.py:72-88`):
  - accepts `{"post": ["threads_user", "threads_search", "threads_feed"]}` and
    `{"url": {"hosts": ["www.threads.com", "threads.com", "*.threads.net", "threads.net"]}}`;
  - produces `comments` (via `get_replies`; context items without authors,
    `observe/ingest/resolvers/__init__.py:23-25`) and `post` (via `get_details`, 1 GraphQL
    request);
  - `account_platform="threads"` (the egress pool, as built in T.3), sharing the egress budget;
  - a `context` entry in `sources.yaml` and a policy line in `config/context.yaml`, e.g.
    `min_comments: 3`, `daily_cap: 50`.
- `post` by URL is cheap and useful: an outlet's Facebook post often links its Threads post, and
  vice versa. Do that part first.

### B.9 Retention and personal data

- Nothing new is needed. `observe-retention` already nulls `payload` after 30 days for every
  platform (`observe/ingest/retention.py:23`, `docs/specs/ingestion.md:181`), and
  `ingest_errors.raw_content` likewise.
- `raw_item` already drops authors, mentions and profile pictures for search and feed (§B.6).
- Corpus:
  - `threads_user` recordings of outlets are public and may be committed, trimmed, with a
    `corpus/manifest.yaml` entry (`docs/specs/implementation-plan.md:83-87`);
  - search and feed recordings, and any replies, go to `corpus-local/`.

### B.10 Tests

Same seams as for Facebook (`docs/specs/ingestion.md:252-260`):

1. **Vendored parsers.** The ported upstream assertions on the public fixtures (§B.2). They catch a
   re-vendor that changes the mapping.
2. **Scraper at its boundary.** Replace the vendored session with a stand-in serving recorded
   threads.com answers, as `tests/ingest/test_scraper_facebook_page.py:39-59` replaces
   `requests.Session`. Check only the contract: exit code, output lines, cursor, requests file,
   stderr. Cases:
   - 200 page, then a stored cursor reaching old threads (stop after 3; a pinned post doesn't
     stop it);
   - first run (cursor set, no paging);
   - 403, 429, and an HTML body: exit 3, and **exactly one request sent** (the stop-on-first-block
     guarantee);
   - login redirect / null user: exit 4;
   - an empty first page: exit 4;
   - 200 `execution error`: exit 1, message names the query;
   - budget 0 and budget 1: stops, warning, no extra request;
   - unwritable requests file: message;
   - a bad cursor string: exit 1.
3. **Ingest seam.** Recorded scraper output → inbox rows, in the test Postgres (as
   `tests/ingest/test_ingest_facebook_page.py`). Covers: a self-thread joined into one item; a
   repost by the outlet; a quote; an image-only post as `nothing_to_read`; Vietnamese diacritics
   intact; engagement update in place on re-ingest; an edited post as a new version; offers.
   - That test reads `config/sources.yaml` (`tests/ingest/test_ingest_facebook_page.py:22`). Either
     the user adds the trial sources there, or the Threads tests build `registry.Source` objects
     themselves. The second needs no edit to the user's file.
4. **Job runner.** No new tests needed, beyond one for the shared `account_platform` lease (§B.4):
   three Threads platforms draw on one budget, and exit 3 cools it for all.

Fixtures are recorded during the trial with a record mode in the scraper:
`--record DIR` writes each raw response body next to the output, never with
`THREADS_DEBUG_DIR`. No test talks to threads.com.

### B.11 Rollout: the 24-hour trial

The trial from the 2026-11-09 note (§5 there), made concrete:

1. **Where:** the production egress IP. The hosting provider isn't chosen yet
   (`docs/specs/implementation-plan.md:215`), so until it is, run from the development host, and
   **repeat on the real host before enabling**. Datacenter IPs may be treated differently from the
   home line: unverified.
2. **What:** the built scraper in the `ingest-cron` image with 5 `threads_user` sources at 15 min,
   1 `recent:` search at 30 min, and `VN` feed hourly. All on the egress account at
   `--hourly-budget 60`, with `--record` on.
3. **Measure:**
   - runs by exit code;
   - the time of the first exit 3, if any;
   - requests per hour;
   - items per run;
   - share of items with non-empty Vietnamese text;
   - `published_at` vs fetch time (lag);
   - duplicate rate in search;
   - payload size;
   - whether self-threads and pinned posts behave as above.
4. **Pass:**
   - ≥ 99% of runs exit 0;
   - no exit 3, or blocks that clear within the cooling hour;
   - text yield matches the profiles by hand for 20 random items;
   - doc_ids still answer, with no exit-1 "execution error".
5. **Write up** the result in `docs/research/` and record fixtures from it.

**Handles:**
- No Vietnamese outlet or HCMC account was confirmed. Logged-out page GETs (WebFetch, 2026-11-14)
  of `@vnexpress.net`, `@vnexpress`, `@tuoitre.vn`, `@baotuoitre`, `@thanhnien`, `@baothanhnien`
  and `@tintucvtv24` all came back as the "Threads • Log in" page.
- `@zuck` came back as a real profile ("5.7M followers"), so the method works. `fetch.get_page`
  treats a login redirect as "user not found" (`fetch.py:301-302`).
- Those guesses are therefore most likely not the outlets' handles. A login wall served to that
  one fetcher can't be ruled out.
- **To confirm by hand** (from the outlets' websites or their Facebook pages):
  - VnExpress, Tuổi Trẻ, Thanh Niên, SGGP, VTV24, VOV Giao thông, Báo Pháp Luật TP.HCM,
    HTV / HTV Tin tức;
  - the city's official accounts (Cổng thông tin điện tử TP.HCM, Công an TP.HCM);
  - community pages already followed on Facebook, if they post on Threads.

### B.12 Risks

- **doc_ids go stale.** They are seven weeks old, and nobody upstream re-harvests them. Mitigation:
  - exit 1 with "re-harvest" in the message, and the 3-failure alert (`ingestion.md:184`);
  - a documented re-harvest procedure, ours, following `queries.py:17-21`, tested on a recorded
    bundle;
  - the trial tells us whether they work today.
- **Logged-out access tightens.** Login walls are the site's only defence, per the author
  (`fetch.py` docstring). If Meta puts the profile tab behind login, this approach ends; there is
  no logged-in fallback we want. Mitigation: apply for official API Advanced Access in parallel
  (§A.5).
- **IP blocks.** A single egress IP, untested at our rate. Mitigation: the egress account (§B.4)
  stops all sources on the first block. Proxies only by explicit decision (§B.5).
- **Silent degradation.** Empty edges or a parser mapping change produce nulls, not errors (§A.3).
  Mitigation: exit 4 on an empty first page; the "all invalid" failure (`ingestion.md:233`);
  text-yield checks in the trial and in a later soak.
- **Supply chain.** curl_cffi bundles a native libcurl. Mitigation: hashed, binary-only, separate
  lock (§B.2); reviewed bumps.
- **Legal / terms.** Same as Facebook (`ingestion.md:277`) and the 2023 notice to `junhoyeo`
  (previous note, §3). Logged out, it at least risks no account.
- **Upstream abandonment.** A one-shot code drop by a vendor of a paid API. Vendoring with
  recorded patches means we own it from day one.
- **Media URL expiry.** `media_urls` may stop resolving within days (unverified). That only matters
  if a client ever shows them.

### B.13 Open questions for the user

1. **Go/no-go on the trial** from the current host, knowing it must be repeated on the production
   host (§B.11).
2. **Egress account in the pool** (recommended) or no account (§B.4).
3. **Cursor holding the user id** (1 request per run) or the plain-ISO cursor (2 requests) (§B.3).
4. **Scope:** `threads_user` only, or also search and the VN feed? Both bring only private people's
   posts, which are useful for the city map but go through the privacy path (§B.6, §B.9).
5. **The handles:** which outlets and city accounts, confirmed by hand (§B.11).
6. **Self-threads as one item** (recommended) or one item per post (§B.6).
7. **File the official API App Review** now, in parallel (§A.5)? It needs a Meta app with the
   Threads use case, and possibly Business Verification.
8. **Replies resolver:** later, after trial data shows whether replies carry locations (§B.8).

### B.14 Slices

| # | Slice | Done when |
|---|---|---|
| T.1 | Vendor `threads/` at `190edf73f5` with LICENSE, `VENDORED.md` and the five patches; hashed `requirements-threads.lock` with `curl_cffi==0.17.0`; Dockerfile install step; ported parser tests on the upstream public fixtures | the image builds from a clean checkout with `--require-hashes --only-binary :all:` for the Threads lock, and `pip check` passes; ported parser tests pass; a test proves one blocked request raises at once with no sleep and no second request |
| T.2 | `scrapers/threads.py` (`user` mode), `platforms/threads_post.py`, the `threads_user` platform in registry / job / platforms; URL normalisation for `l.threads.com` and `threads.net` in Python and Rust; Threads hosts in `_SOCIAL` | contract tests against recorded-shaped stand-ins (§B.10, cases 2) give the right exit codes, cursor and requests file; ingest-seam tests on the upstream public fixtures give the expected rows (self-thread joined, image-only skipped, edit → version) |
| T.3 | Egress account: `account_pool` on `ScraperSpec`, `CREDENTIAL_FOLDERS["threads"]`, `/secrets/threads` mount | job-runner test: two Threads sources share one budget; exit 3 cools both |
| T.4 | **24 h trial** (§B.11) with `--record`; write-up; fixtures from 3–5 outlets committed, trimmed, in the manifest | write-up in `docs/research/`; the ingest-seam tests re-pointed at real Vietnamese recordings pass; go/no-go recorded |
| T.5 | `search` and `feed` modes, `threads_search` / `threads_feed` platforms (if chosen) | recorded search and feed output (local corpus) ingests with no author kept anywhere in the payload |
| T.6 | `threads` resolver, `post` by URL first, then `comments` if T.4 shows replies with places; pipeline `context.rs` link kind and policy lines | recorded post pages and replies (local corpus) answer requests; a threads.com link in a Facebook post becomes a `post` target |

Blocking decisions: §B.13 items 1–3 before T.2/T.3, and item 5 before T.4.

**Built:** T.1 (2026-11-14). The package is `observe/ingest/vendor/threads_scraper/` (patches in
its `VENDORED.md`), with the lock and Dockerfile step, and `tests/ingest/test_threads_vendored.py`
on the public fixtures in `corpus/threads/upstream-190edf73f5/`. Differences from §B.2:
- patch 5 is upstream's `search_tag(tag)` without the counts page by default, rather than a GraphQL
  call in our scraper;
- the hook is the public `fetch.before_request`;
- `ssr.prefetched` writes its warning itself (stderr, `observe-warning:`), which the job runner
  records like the scraper's own;
- the tests are in `tests/ingest/test_threads_vendored.py` (parsers and patches together);
- the video and carousel fixtures belong to private people, so they are not copied and the
  `media` mapping is untested. T.4's recordings of outlets should cover it, which T.2's
  "image-only skipped" depends on.

**Built:** T.2 (2026-11-14), with the user's choices: the cursor holds the user id (§B.13 item 3),
and a self-thread is one item (item 6).
- `observe/ingest/scrapers/threads.py` (`--mode user`), `observe/ingest/platforms/threads_post.py`,
  the `threads_user` platform in the registry, the job's scraper table and the platform table.
- Threads URLs in `observe/ingest/urls.py` and `pipeline/src/urls.rs` (shared cases in
  `tests/cases/urls.yaml`), with `xmt` a tracking parameter; Threads hosts left out of the article
  resolver.
- Differences from §B.3 and §B.6: the job's timeout is 120 s (a run sends at most 2 requests of
  30 s each, plus spacing); an unavailable root is skipped as nothing to read (a deleted post isn't
  broken data, and a run of them must not fail the source); the
  hovercard lookup is called directly, not through `users.lookup`, whose in-process cache would
  make a run's request count depend on what ran before. Text is joined, then whitespace-collapsed
  like every other platform's, so the `\n\n` between posts reads as a space.
- The recorded tab has an image post and a video post, so the media mapping is tested after all.
- Not in T.2: the context offers' Threads post targets have no resolver yet (T.6), and the
  pipeline still calls a threads.com link found in text an `article` (T.6).

**T.5 is specified in `docs/specs/threads.md`** (2026-11-14). It replaces the §B.1 and §B.14 shape
of search and feed:
- one `threads_search` source holds a list of queries (`recent:`, `top:`, `tag:`);
- `threads_trending` reads the Vietnam feed, searches the topic tags trending in it plus the
  operator's always-search tags, and stores no author.

**Built:** T.3 (2026-11-14), the egress identity as §B.4 recommends, with one change: the pool is
named `threads`, not `threads_user`, since the search and trending platforms lease it too.
- `ScraperSpec.account_pool` (the pool a scraper leases from); `threads_user` leases `threads`.
- `observe-register-account --platform threads` checks the egress file (`{"egress": "direct"}`;
  anything else, a proxy included, is refused until §B.5), and the scraper checks it again
  before sending, with exit 1 on a bad file.
- The `/secrets/threads` mount for `ingest-cron` and `ops` (missing folder: Compose refuses to
  start, as for Facebook's); the ops check registers an egress and reads it from `ingest-cron`.
- Before a Threads source runs: create `secrets/threads/egress-default.json` and register it
  (README). Until then, Threads jobs end `skipped_no_account`.
- Known, left as they are (review of T.3):
  - an exit 1 reports `error` on the shared egress, so 3 in a row cool every Threads source for
    30 minutes, which fits a shared cause (a 5xx, a stale query) and rarely trips on one source's
    bad cursor, since any ok run resets the count;
  - an exit 4 (unknown handle, empty first page) reports `ok`, so one bad handle never pauses the
    others; the empty-page signal shows in the source's own failures and alerts instead;
  - jobs due on the same tick queue for the one lease (3-minute wait). A run takes seconds, so
    about 20 sources fit, but a run hanging to its 120 s timeout can push the last ones to
    `skipped_no_account` until their next interval: stagger intervals as the list grows;
  - `skipped_no_account` raises no alert, so a Threads source added before the egress is
    registered is silent apart from `observe-status`. Register the egress first (README).

**Built:** T.5 (2026-11-14), per `docs/specs/threads.md` (its "Built" section), ahead of the
trial. The handles for `threads_user` couldn't be confirmed: none of 15 major Vietnamese outlets'
homepages (VnExpress, Tuổi Trẻ, Thanh Niên, SGGP, VTV, VOV, PLO, HTV, Dân Trí, Znews, NLĐ, VOH,
Lao Động, VietNamNet, Kênh 14) links a Threads account, while several link TikTok; Tuổi Trẻ has
reported a `baotuoitre` Threads account impersonating it (tuoitre.vn, 2026). So the trial
(T.4) starts with the discovery sources, and `threads_user` waits for handles an outlet itself
links to.

**Trial (T.4), first runs 2026-11-14, from the development host's address:**
- **`threads_search`, 5 queries:** ok in 21 s, with 5 requests (one per query), 52 new threads,
  no block, no author kept.
  - Per query: `recent:kẹt xe` 10, `recent:ngập` 12, `recent:tphcm` 11, `tag:saigon` 19,
    `top:TP.HCM` none new (its results were already found first).
  - Content: the recent searches are within the last day. A good share is ads (property, jobs,
    sales), which the quality gate is for. `tag:saigon` reaches back to 2024: popular, not recent.
- **`threads_trending`:** the first request failed with an "execution error". The logged-out feed
  query `BarcelonaLoggedOutFeedContainerQuery` (doc_id 28061533613519029) no longer answers.
  - A re-harvest attempt (the logged-out home page and its 340 script bundles, from
    `static.cdninstagram.com`) found no feed query: the bundles define 133 operations, none of
    them the logged-out feed (nor search, which still works with its old id, so modules load
    lazily).
  - The page preloads no feed either. So either Threads no longer serves a logged-out feed, or it
    loads the feed in a way the upstream notes don't cover. Unresolved.
  - The trending source is off, and its city tags (`tphcm`, `hochiminhcity`) moved to the search
    source.
- The trial goes on with the search source every 30 minutes (7 queries, 14 requests an hour),
  recording every answer to the scraper-state volume (`threads-record/`). The write-up and
  fixtures follow after 24 hours.
- **Feed found (same day):** only the container query is broken, and it fails for `US` as well
  as `VN`. `BarcelonaLoggedOutFeedPaginationQuery` (doc_id 27415737871435264) with no cursor
  returns the first page: 7 threads for VN, with topic tags, and no further page. The scraper
  now reads the feed with it (commit `d295cb6`), and trending is back on.
  - First live trending run: ok in 33 s, with 7 requests (1 feed page, 3 always-search tags,
    3 trending tags), 121 threads seen and 120 new (one already found by search).
  - The trending tags were "MB x Golden Disc Awards 2027", "Ngân Butter × Shizuka" and "Nomad
    Sculpt": entertainment, as the spec expected. The city tags (`saigon`, `tphcm`,
    `hochiminhcity`) gave 18–19 threads each.
  - The search source's tag queries moved back to the trending source's always-search list,
    leaving search 4 keyword queries. About 15 requests an hour together.

**Built:** T.6, the `post` part (2026-11-14).
- `observe/ingest/resolvers/threads.py`: a Threads post link (`/@user/post/<code>`, `/t/<code>`,
  threads.net) becomes a context of kind `post`. It costs one GraphQL request
  (`BarcelonaPostPageTargetQuery`), on the egress identity's budget (`account_platform` threads),
  through the scraper's request counter.
  - A repost reads as the reposted text, and no author comes in (links in the `/t/` form).
  - Results: `gone` for a missing post, `failed` for other errors. A block stops the run
    (exit 3), as does a stale query (exit 1), deferring the rest.
- The pipeline (`pipeline/src/context.rs`) calls a threads.com link found in a text a `post`,
  like a Facebook one.
- `config/context.yaml` has a policy line (`produces: [post]`, `daily_cap: 100`), and
  `sources.yaml` a `context` entry (every 15 minutes, 5 requests a run), off until the trial ends
  so the trial measures its own traffic.
- Only Threads **post** links (`/t/<code>`, `/@user/post/<code>`) are `post` targets, in the
  pipeline (`context::link_produces`) and in both platforms' offers (`urls.produces`). That
  includes a Threads post an outlet attaches to its Facebook post. A profile or tag link is an
  article that no resolver takes.
- A stale query fails each target with a warning instead of stopping the run. A stop defers
  without counting an attempt, and exit 1 would count against the shared egress account.
- Replies (`comments` of a Threads post) are not built. They wait for the trial write-up to show
  whether replies say where things are (§B.8); a post target is `unsupported` until then.

**Event-query evaluation (2026-11-14, 11:30–12:45 UTC).** 20 queries, each an event word paired
with a city term, read through the job runner on the egress account
(`/tmp/threads-eval.yaml` in `ingest-cron`, sources `threads.eval.events-a` and `-b`, 10 queries
each, 30 minutes apart; no block). They were scored together with the trial's own queries on what
the pipeline made of each post.
- **Threads' "recent" search matches a multi-word query close to a phrase, in order, and returns
  at most about 12 threads.**
  - `kẹt xe sài gòn` (10 threads) and `ngập sài gòn` (12) answered. Every `… tphcm` pair, and
    `hỏa hoạn`, `triều cường` and `cúp nước` even alone, answered 0.
  - In the same hour single words answered 5–12 threads and tags about 19, so the zeros are real,
    not a quiet block.
- **Bare event words are fresh but never about the city:** `tai nạn`, `cháy`, `mất điện`,
  `kẹt xe` and `ngập` gave 149 threads with 0–1 naming a city place and 1 accepted.
  - `cháy` is mostly slang ("on fire").
  - `kẹt xe` also matches Indonesian and Albanian posts (accent-folded matching).
- **Ranked by posts placed on the map:**
  - `recent:tphcm`: 59 threads, 17 placed, 19 accepted.
  - `tag:tphcm`: 41 threads, 8 placed.
  - `recent:ngập sài gòn`: 12 threads, 5 placed.
  - Everything else: 0–1.
  - The trending tags: 0 accepted of 125. `tag:saigon` and `tag:hochiminhcity` are mostly stale
    (median age 245 h and 1,144 h).
- **What the placed posts are:** of 47 posts understood, 1 is in an event category (a ministry's
  expressway directive, national news reposted). The rest are `other` (classifieds: rooms, jobs,
  shops, a cat hotel) or `community` (an exhibition, a badminton meetup, a free health check, a
  game tournament). `ngập` in those posts is mostly "ngập tràn" (full of), not floods.
- **Conclusion:** logged-out Threads search gives the city's "what's on" (events, meetups) and
  classifieds, not incidents. Keep `recent:tphcm` and `tag:tphcm` (and perhaps `recent:ngập sài
  gòn`). Drop the bare event words, the trending tags and the stale city tags. Incidents should
  come from news (Báo Mới, `docs/research/baomoi.md`) and Facebook community pages. The quality gate
  passes many classifieds (30 of 59 `recent:tphcm` threads carry ad signals); its ad rules need
  Vietnamese job and sales patterns.
