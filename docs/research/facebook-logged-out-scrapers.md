# Facebook without an account: logged-out scrapers, survey and shortlist

Researched 2026-11-24. Read-only: no third-party code was installed or run. Repo facts come from
the GitHub API (`api.github.com/repos/<owner>/<repo>`, `/search/repositories`, `/search/issues`,
`/issues/<n>/comments`) and from shallow clones read on that date, cited at the commit read. Claims
about live behaviour (what works logged out, block rates) are the authors' claims, not ours, unless
they are marked **observed** (section 1), meaning we saw it in our own unauthenticated GETs.

Goal: read public Facebook **pages** (timelines) without a Facebook account, and if possible
public groups, post comments and search, as scrapers that fit `docs/specs/ingestion.md`: one
process per source, JSON Lines out, a cursor, exit codes 0/2/3/4/1, polled every 10–60 min. Today
the `facebook_page` scraper reads timelines with leased, logged-in cookie files through
`facebook-gql-scraper` pinned at `afe9492` (`pyproject.toml` line 13; ingestion spec, "facebook_page
raw item"). Accounts die quickly (one after about a day) and logged-in scraping breaks Facebook's
terms (ingestion spec, "Platform risk").

**Short answer.** Logged out, a page's HTML ships **only its newest post** plus a pagination cursor
(observed on two pages). Everything beyond that depends on whether Facebook answers a GraphQL
timeline "refetch" (the query the site uses to load more posts) from a logged-out caller. Three
projects updated in October–November 2026 say it does, and one careful project (July 2026) says it
does not. We could not settle this without sending a POST, which this survey didn't do.
Section 5 proposes a test that would.

## 1. What Facebook serves logged out (observed)

Ten read-only GETs, 2026-11-24 around 16:40 UTC, from one residential-type
address. We used `curl` with a desktop Chrome User-Agent, `Accept: text/html`, and, where stated,
`sec-fetch-mode: navigate` / `sec-fetch-dest: document`. There were no cookies. Saved bodies are
in the session scratchpad (`…/scratchpad/fb/curl/`), not in the repo.

| URL (logged out) | Result | What was in it |
|---|---|---|
| `www.facebook.com/tintucvtv24` (VTV24 page, in `config/sources.yaml`) | 200, 1.28 MB, no redirect | Comet shell with 110 `data-sjs` Relay blocks; `ProfileCometHeaderQuery` and `ProfileCometTimelineFeedQuery` payloads; **exactly one `Story`** (created 16:00 UTC, 41 min before the fetch; Vietnamese text intact); a `page_info` with `has_next_page: true` and an `end_cursor`; an `LSD` token; `useCometLogInFormQuery` alongside |
| `www.facebook.com/SGCT1` (Sài Gòn Của Tôi) | 200, 0.98 MB | Same shape: **one `Story`** (newest post, `pfbid` permalink), `has_next_page: true`, the page's numeric id |
| `www.facebook.com/SGCT1/posts/pfbid0RAw5q…` (that post) | 200, 0.80 MB | `CometSinglePostDialogContentQuery` payload: post text, `reaction_count` 149, `comments.total_count` 7, and `Comment` nodes (14 typename hits, so some first-page comments ship) |
| `www.facebook.com/tintucvtv24/posts/<id>` (a video post) | 200 after redirect to `/videos/<slug>/<id>/` | `CometVideoHomeNewPermalinkHeroUnitQuery` payload, title = post text; no `Comment` nodes |
| `www.facebook.com/plugins/page.php?href=…tintucvtv24&tabs=timeline` | 200, 88 KB | JS shell only: no post HTML, no `data-utime`, no Relay data. Posts would load client-side (not followed) |
| `www.facebook.com/plugins/post.php?href=<post URL>` (both posts above) | **400** "Sorry, something went wrong" | Nothing. Unverified whether an `app_id` or `Referer` would change this |
| `mbasic.facebook.com/tintucvtv24` | **400** error page | – |
| `m.facebook.com/tintucvtv24` (Android UA, no `sec-fetch-*`) | **400** error page | – |
| `m.facebook.com/tintucvtv24` (Android UA, with `sec-fetch-*` navigate headers) | 200 after redirect to `/@tintucvtv24/` | Page header only, then "Posts · Loading more… · Log in to get all the details and all the updates from Pages you follow". No post data |

What this means:

- **The logged-out page timeline is one post deep in HTML.** This matches tamnd/facebook-cli's
  claim: "Signed out, Facebook ships exactly one post with a profile page and refuses to page"
  ([authentication.md](https://github.com/tamnd/facebook-cli/blob/f50ef61d4d8444d7902f5c15791b097f49e72e5e/docs/content/guides/authentication.md),
  "What tier 1 adds"). Whether the cursor can be spent logged out is the open question (section 3).
- A post permalink logged out carries text, counts and some comments. That is enough for a
  resolver ("fetch this post's comments") but not for following a page.
- **mbasic and plain m.facebook are dead ends.** Both returned 400 errors to a plain GET.
  m.facebook with navigation headers returned a page shell with no posts. That rules out
  kevinzg/facebook-scraper and skraper, which parse those HTML front ends (section 2).
- A plain `curl` was enough to get the SSR page. We didn't need `curl_cffi` TLS impersonation,
  which likha7's README says is required
  ([README](https://github.com/likha7/facebook-pages-scraper)). That held for these few requests;
  unverified at polling volume.
- We did not GET a group, so group behaviour below is from authors only.

## 2. Open-source projects

### Summary table

| Project | Lang / license | Last code change | Stars | Logged out? | Fetches | How | Status |
|---|---|---|---|---|---|---|---|
| [XD-MHLOO/facebook-gql-scraper](https://github.com/XD-MHLOO/facebook-gql-scraper) (**ours**, pinned `afe9492`) | Python / MIT | 2026-11-23 (`aee8650`) | 88 | **Yes since `e09b7de` (2026-11-20)**, "anonymous mode" | profile, timeline, post, comments, reactors, groups, marketplace | `POST web.facebook.com/api/graphql/` with doc_ids discovered from JS bundles; anon mode sends no `fb_dtsg` | Active; anon mode 4 days old, untested by its own test suite |
| [mohdtalal3/facebook_post_comment_scraper](https://github.com/mohdtalal3/facebook_post_comment_scraper) | Python / MIT | 2026-11-15 (`0dccf9f`) | 52 | Yes (claimed default) | page timeline, group feed, single post, comments + replies, images | `POST www.facebook.com/api/graphql/` with hard-coded doc_ids, `av=0`, empty `fb_dtsg`; rotating proxy suggested for anon | Active, 1 developer, Flask GUI app |
| [FaustRen/facebook-graphql-scraper](https://github.com/FaustRen/facebook-graphql-scraper) | Python / MIT | 2026-11-12 (`0dd489c`) | 97 | Yes (login path dropped) | profile timeline only | Selenium-wire Chrome opens the page logged out, closes the login popup, captures the browser's own `ProfileCometTimelineFeedRefetchQuery`, replays it with `requests` | Maintained; needs Chrome + chromedriver |
| [tamnd/facebook-cli](https://github.com/tamnd/facebook-cli) | Go / Apache-2.0 | 2026-07-30 (`f50ef61`) | 18 | Yes, "Tier 0" | page/profile, **1 timeline post**, post + 20 comments, reactions, photos, videos, events, public group shell; feed paging, group discussion and search need cookies | SSR `data-sjs` Relay blocks, OpenGraph, embed plugins, GraphQL replay of page-shipped ops | Carefully engineered, documents logged-out limits; 4 months without code changes |
| [zaktecs-ai/facebook-comment-scraper](https://github.com/zaktecs-ai/facebook-comment-scraper) | Python / no license | 2026-09-23 (one commit) | 2 | Yes | comments of one public post | SSR, then GraphQL replay with page `lsd`/`jazoest`; optional Firecrawl or Playwright | One-shot code drop; useful reference |
| [kevinzg/facebook-scraper](https://github.com/kevinzg/facebook-scraper) | Python / MIT | 2023-10-30 | 3.3k | Was the classic logged-out tool | – | parses `m.facebook.com` / `mbasic` HTML | **Dead**: 444 open issues; issue #1130 "Example Scrape does not return any posts" (open since 2025-10, with cookies) |
| [moda20/facebook_page_scraper](https://github.com/moda20/facebook_page_scraper) (fork of shaikhsajid1111) | Python / MIT | 2026-09-15 | 22 | Yes (no login code) | page/group posts | Selenium scrolling the page and reading the DOM | Small fixes only; logged-out DOM shows 1 post (section 1), so depth is doubtful (unverified) |
| [sokomishalov/skraper](https://github.com/sokomishalov/skraper) | Kotlin / Apache-2.0 | Facebook module 2024-02-01 | 352 | Yes | page posts | `m.facebook.com` `<article data-ft>` HTML | Facebook part dead (m.facebook ships no posts, section 1) |
| [minimaxir/facebook-page-post-scraper](https://github.com/minimaxir/facebook-page-post-scraper) | Python | 2019, **archived** | 2.1k | No (Graph API token) | – | old Graph API | Dead |
| [harismuneer/Ultimate-Social-Scrapers](https://github.com/harismuneer/Ultimate-Social-Scrapers) (was Ultimate-Facebook-Scraper) | – / none | pushed 2025-06-07 | 3.2k | – | – | Repo is now a list of links; the old tool logged in with Selenium | Out of scope |
| [SSujitX](https://github.com/SSujitX/facebook-pages-scraper), [likha7](https://github.com/likha7/facebook-pages-scraper), [wael-sudo2](https://github.com/wael-sudo2/facebook-page-info-scraper) page-info scrapers | Python / MIT | 2026 | 0–72 | Yes | page metadata (name, followers, contacts), not posts | GET page / about HTML, OpenGraph | Not useful for timelines |

The `moda20/facebook_scraper` fork of kevinzg named in our brief returns 404 on the GitHub API
today; the moda20 repo that exists is the `facebook_page_scraper` fork above. A newer kevinzg fork,
[pb2106/facebook-scraper](https://github.com/pb2106/facebook-scraper), is said to fix #1130
([comment, 2026-11-21](https://github.com/kevinzg/facebook-scraper/issues/1130)); not reviewed.
Out of scope as paid services: Bright Data's
[facebook-scraper](https://github.com/brightdata/facebook-scraper) repos (clients for its paid API,
per their descriptions), the [apivault-labs](https://github.com/apivault-labs/n8n-nodes-apivault-facebook)
wrappers (Apify actors), and the Apify Store Facebook actors. A
[2026 changelog of one actor](https://apify.com/netdesignr/facebook-posts-scraper/changelog) mentions
fixes for "logged-out public pages". We found no Scrapling-based Facebook scraper.

### XD-MHLOO/facebook-gql-scraper, anonymous mode (details)

This matters most because it is already our dependency. We read commit `aee8650` (2026-11-23).

- `FacebookContext(cookies_file=None)` now means anonymous
  ([`facebookGraphql.py` L66](https://github.com/XD-MHLOO/facebook-gql-scraper/blob/aee865001d31cf86869a07471f1135ef71a53b16/facebook_gql_scraper/facebookGraphql.py#L66)).
  Anonymous mode GETs `www.facebook.com` with navigation headers, scrapes the `LSD` token (L276),
  and POSTs to `https://web.facebook.com/api/graphql/` (L428) with `doc_id` and `variables`, but
  no `fb_dtsg`. As far as we read it, `lsd` is sent only to `/ajax/navigation/`, not with GraphQL
  posts (L414–421 and `post_ajax_navigation`).
- The timeline uses `ProfileCometTimelineFeedRefetchQuery` (`structures.py`, `Profile.get_posts`).
  This is the same refetch query mohdtalal3 and FaustRen use logged out.
- New error mapping (L210–221): "Rate limit exceeded" → `RateLimitExceededError`, "Unauthorized
  logged out query" → `LoginRequiredError`. **Caution:** tamnd says the logged-out "Rate limit
  exceeded" with code 1675004 "is not a rate limit at all, it is an allowlist refusal for an
  operation signed-out readers are not given"
  ([authentication.md](https://github.com/tamnd/facebook-cli/blob/f50ef61d4d8444d7902f5c15791b097f49e72e5e/docs/content/guides/authentication.md),
  "When Facebook says no";
  [`graphql.go` L34](https://github.com/tamnd/facebook-cli/blob/f50ef61d4d8444d7902f5c15791b097f49e72e5e/fb/graphql.go#L34)).
  If tamnd is right, our wrapper would map a permanent refusal to exit 3 and keep cooling the
  egress identity instead of exiting 4.
- Author's claims (unverified): "No account required. Limited to public data with strict rate
  limits; results may be incomplete" ([README L59](https://github.com/XD-MHLOO/facebook-gql-scraper/blob/aee865001d31cf86869a07471f1135ef71a53b16/README.md#L59)).
  The docs don't say which operations work anonymously. The test suite builds only an
  authenticated context (`test/fgs_unittests.py` L44). The repo has no issues, open or closed
  (GitHub issue search, 0 results).
- Audit notes: an "empty node" response is retried up to 10 times with **no sleep** (L507–508;
  there is no `sleep` anywhere in the package). The progress message says "with backoff". That
  would spend budget silently and look like a burst. Doc_id discovery fetches JS bundles from a
  reference page; unverified whether logged-out pages expose every bundle it needs. The state file
  keeps doc_ids but not the LSD token in anonymous mode (`_save_state`).
- Fit: best possible. Same raw item, same parser, same scraper module. Moving to anonymous mode
  means bumping the pin past `e09b7de`, building the context without a cookie file, and leasing
  an egress identity like Threads does (ingestion spec, "Account pool") instead of a Facebook
  account. The code path is 4 days old and nobody has reported on it yet.

### mohdtalal3/facebook_post_comment_scraper (details)

- Created 2026-02-02, 57 commits, latest `0dccf9f` (2026-11-15, "Fetch comments via
  CometSinglePostDialogContentQuery storyID first page"). Pointed to as the working replacement
  for kevinzg ([#1130 comment, 2026-11-19](https://github.com/kevinzg/facebook-scraper/issues/1130)),
  by its own author.
- Logged out it sends `av`/`__user` = `"0"` (`config.user_id()` returns `c_user` or `"0"`,
  [L73](https://github.com/mohdtalal3/facebook_post_comment_scraper/blob/0dccf9f378622930994ed9e7e7989f70fb9367a8/scraper/config.py#L73))
  and an empty `fb_dtsg`, with no `lsd`, to `https://www.facebook.com/api/graphql/`. Doc_ids are
  hard-coded: timeline `28591463417151325` `ProfileCometTimelineFeedRefetchQuery`, `count: 3`,
  server-side `afterTime`/`beforeTime`
  ([`page_posts.py` L16, L33–79](https://github.com/mohdtalal3/facebook_post_comment_scraper/blob/0dccf9f378622930994ed9e7e7989f70fb9367a8/scraper/page_posts.py#L16)).
  Group feed: `25716860671307636` `GroupsCometFeedRegularStoriesPaginationQuery`
  ([`group_posts.py` L16](https://github.com/mohdtalal3/facebook_post_comment_scraper/blob/0dccf9f378622930994ed9e7e7989f70fb9367a8/scraper/group_posts.py#L16)).
  The timeline doc_id has been unchanged since 2026-10-05 (`git log -S`).
- Author's claims (unverified): "All optional: public content works without any setup"
  ([README L84](https://github.com/mohdtalal3/facebook_post_comment_scraper/blob/0dccf9f378622930994ed9e7e7989f70fb9367a8/README.md#L84)).
  "Rotating proxy (anonymous sessions)" is offered. Its block detector treats 403/429/503 and
  bodies containing "checkpoint", "login_required", "you must log in" or "blocked" as IP blocks
  ([`proxy_utils.py`](https://github.com/mohdtalal3/facebook_post_comment_scraper/blob/0dccf9f378622930994ed9e7e7989f70fb9367a8/scraper/proxy_utils.py)),
  which suggests anonymous blocking is common enough to design around.
- Audit notes: `retry_request` retries 5 times with proxy rotation; we'd bypass that. Module-level
  globals for session state. The `scraper/` package has no web code and only needs `requests`, so
  it could be vendored.
- Fit: a good second reference for logged-out doc_ids and variables, especially **group feeds**.
  Not a runtime: one developer, a GUI app, doc_ids only fixed by hand.

### FaustRen/facebook-graphql-scraper (details)

- v1.2.1 (2026-11-12): "Anonymous timeline requests now reuse the `variables` captured from the
  browser's own `ProfileCometTimelineFeedRefetchQuery` request"; "Each pagination round currently
  returns the number of posts requested by the browser (typically 2)"; "Removed the login-based
  example … login-based scraping is not currently planned"
  ([CHANGELOG](https://github.com/FaustRen/facebook-graphql-scraper/blob/c2e475b846323500d210c0f11e1799c89eb1aa79/CHANGELOG.md)).
- That a logged-out browser *fires* a refetch query when it scrolls is the strongest hint that
  logged-out paging exists, but it is the author's report, not ours.
- Needs `selenium_wire==5.1.0` and a chromedriver
  ([requirements.txt](https://github.com/FaustRen/facebook-graphql-scraper/blob/c2e475b846323500d210c0f11e1799c89eb1aa79/requirements.txt)).
  Open issues include group feeds failing
  ([#8](https://github.com/FaustRen/facebook-graphql-scraper/issues/8),
  [#13](https://github.com/FaustRen/facebook-graphql-scraper/issues/13)).
- Fit: a browser per run is too heavy for 10-minute polling of many pages. Reference only.

### tamnd/facebook-cli (details)

- The most explicit statement of logged-out limits. It defines eight "surfaces" and two tiers
  ([`surfaces.go`](https://github.com/tamnd/facebook-cli/blob/f50ef61d4d8444d7902f5c15791b097f49e72e5e/fb/surfaces.go)):
  - Feed at tier 0 is `ProfileCometTimelineFeedQuery` with depth "1 post". At tier 1 (cookies)
    it is "paged".
  - "a public group": "by numeric id logged out … tier 0 is best effort, Facebook cuts the group
    route off after a few dozen requests". Group feed through
    `CometGroupDiscussionRootSuccessQuery` is listed at tier 0, but the guide says "`fb group feed`
    needs a session for most groups".
  - Search: "Facebook answers a signed-out search with a 404"
    ([`pkg/fbid/url.go` L211](https://github.com/tamnd/facebook-cli/blob/f50ef61d4d8444d7902f5c15791b097f49e72e5e/pkg/fbid/url.go#L211)).
- Note it pages with `ProfileCometTimelineFeedQuery`, not the `…RefetchQuery` the three Python
  projects use. The disagreement may come down to which operation is allowlisted logged out
  (unverified).
- Throttling claims (unverified): "Facebook throttles by URL, and it throttles a signed-out reader
  harder than a signed-in one". When it does, it answers with the login page (HTTP 200). `/nasa` was
  walled while `/nasa/photos` kept working, "and `/nasa` came back about fifteen minutes later".
  The security interstitial "blocked by our security systems" also comes back as HTTP 200
  ([`page.go` L70–100](https://github.com/tamnd/facebook-cli/blob/f50ef61d4d8444d7902f5c15791b097f49e72e5e/fb/page.go#L70)).
  These login-wall and interstitial tests are the ones our wrapper needs for exits 3 and 4.
- `www.facebook.com` sometimes redirects logged-out readers to `web.facebook.com` and can bounce
  between the two ([`urls.go`](https://github.com/tamnd/facebook-cli/blob/f50ef61d4d8444d7902f5c15791b097f49e72e5e/fb/urls.go)).
  We saw no redirect in our GETs.
- Fit: Go, CLI or HTTP server, no cookies needed for one post per page. Polling the page HTML
  every 10 min would catch at most one new post per poll. That is fine for a slow page and loses
  posts on a busy one (VTV24 posts many times an hour). Good as a design reference, and for page,
  post and comment resolvers.

### zaktecs-ai/facebook-comment-scraper (brief)

Comments of one public post, logged out. It reads the first page from SSR, then replays
`CometUFICommentsProviderQuery` / `Depth1CommentsListPaginationQuery` with the page's own `lsd` and
`jazoest`, 10 comments per page. Fallback doc_ids are pinned
([`config.py` L60–69](https://github.com/zaktecs-ai/facebook-comment-scraper/blob/569483cf24041dc64d37088dfb2cc56f29ad5ef5/fbscraper/config.py#L60)).
Author says `Sec-Fetch-Mode: navigate` "is the gate" for the SSR GET; consistent with our m.facebook
result. Datacenter/VPN IPs get the security interstitial (README troubleshooting table). No license
file, so it can't be vendored; reference for a comments resolver.

## 3. The open question: does logged-out timeline paging work?

| Says yes (author claims) | Says no |
|---|---|
| XD-MHLOO anon mode, 2026-11-20 (timeline via `…RefetchQuery`; "results may be incomplete") | tamnd/facebook-cli, 2026-07-30: "refuses to page"; feed at tier 0 = 1 post |
| mohdtalal3, 2026-11-15 ("public content works without any setup"; `…RefetchQuery`, `count: 3`) | The page HTML we fetched: 1 post (observed); m.facebook: "Log in to get all the details" (observed) |
| FaustRen, 2026-11-12 (browser's own refetch, ~2 posts per round) | |

These can all be true at once. Facebook may allow the refetch logged out but throttle it hard,
per IP or per URL, which would explain "strict rate limits", "rotating proxy" and "few dozen
requests". This needs one test (section 5).

## 4. Official alternatives

| Route | What it gives | Who can get it | Fit | Source |
|---|---|---|---|---|
| **Page Public Content Access** (Graph API feature) | `/page/feed`, `/page-post`, `/page-post/comments`, Pages Search; "Analyze and/or display posts and engagement on Pages" | Needs App Review and **business verification**; "additional contracts may be required". Before review, only Pages whose admins have a role on the app | The sanctioned way to follow pages; a private, unverified project is unlikely to pass review | [features reference](https://developers.facebook.com/docs/features-reference/page-public-content-access) |
| **Meta Content Library + API** | Public posts, Pages, groups, comments, events, Marketplace (8 endpoints) | Researchers at academic or **not-for-profit** institutions, through Research Tools Manager; CASD/ICPSR review; analysis only inside Meta's Secure Research Environment or an approved clean room | Can't feed a production pipeline (data stays in the clean room); not for a news product | [developer docs](https://developers.facebook.com/docs/content-library-and-api), [transparency page](https://transparency.meta.com/researchtools/meta-content-library) |
| **oEmbed** (`oembed_post`, `oembed_video`) | Embed HTML for one known post URL; `author_name`/`author_url` no longer returned since 2025-11-03; "deprecating the oEmbed endpoint for Facebook page posts" | **Tokenless since 2026-06-15**, no App Review; "rate limits may differ" (a snippet found in search says 1,000 requests per endpoint per hour, unverified) | Not discovery: needs the post URL first. Might confirm a post still exists | [2026 tokenless post](https://developers.facebook.com/blog/post/2026/06/15/tokenless-access-to-meta-oembed-apis/), [2025 oEmbed updates](https://developers.facebook.com/blog/post/2025/04/08/oembed-updates/), [oembed_post reference](https://developers.facebook.com/docs/graph-api/reference/oembed-post/) |
| Embed plugins (`/plugins/page.php`, `/plugins/post.php`) | — | Public | page.php is a JS shell with no SSR posts; post.php returned 400 (observed, section 1) | — |

## 5. Shortlist and recommendation

**Pages (first priority).**

1. **Test `facebook-gql-scraper` anonymous mode before anything else.** It is already our
   dependency and parser, so the switch is mostly a pin bump (`afe9492` → `aee8650` or later), a
   `FacebookContext()` without cookies, and a `facebook` egress pool modelled on the Threads one.
   - Test it in a throwaway container from the production egress address:
     - Run `Profile.from_username(ctx, "tintucvtv24").get_posts()` once for 3–5 of our pages.
     - Save the raw responses.
     - Record whether page 2 arrives, how many posts per page, and the error text if refused
       ("Rate limit exceeded" / code 1675004 vs "Unauthorized logged out query").
   - Then run 5 pages every 15 min for 24 h and record refusals, login walls and recovery time.
     This answers section 3 at our rate.
   - Wrapper rules:
     - Stop on the first refusal; don't use the library's 10× no-sleep retry.
     - Map code 1675004 to exit 4 unless the test shows it really is temporary.
     - Treat login-page or interstitial HTML (HTTP 200) as exit 3.
2. **If paging is refused logged out: poll the page HTML for the newest post.** Use the tamnd
   approach: GET the page, parse the one `Story` from `data-sjs`. It's one request per poll and
   works today (observed). Use it only for slow pages (a few posts a day) at a 10–15 min interval.
   It misses posts on busy pages. Keep the logged-in pool only for the busy pages that matter, or
   replace them with the outlet's RSS or website (spec: "Prefer RSS and websites").
3. **mohdtalal3 and tamnd as references** for doc_ids, variables and wall detection when (1) breaks.
   Don't run them.

**Groups (second priority).** Only the authors say logged-out group reading works: mohdtalal3's
`GroupsCometFeedRegularStoriesPaginationQuery` and tamnd's "best effort … cut off after a few
dozen requests". Both FaustRen group issues are open. Expect it to be fragile. Test it only after
pages, with the same harness and one public HCMC group by numeric id.

**Comments of a known post** (a resolver): the permalink GET returns text, counts and the first
comments logged out (observed). zaktecs-ai and tamnd show how to page further. This is the most
reliable logged-out use.

**Search:** not available logged out (tamnd: 404). Keep it out of scope.

**Ruled out:** kevinzg/facebook-scraper, skraper, anything mbasic or m.facebook (dead front ends),
the embed plugins, Selenium/Playwright-per-run tools (FaustRen, moda20) at our polling rate, and
the Content Library (research only).

## 6. Risks

- **Terms and legal.** In *Meta v. Bright Data* (N.D. Cal., 2024-01-23), the court held Meta's
  terms "do not apply to and prohibit Bright Data's scraping of publicly available data while
  logged off" ([Farella Braun summary](https://www.fbm.com/business-litigation/publications/major-decision-affects-law-of-scraping-and-online-data-collection-meta-platforms-v-bright-data/),
  [Goldman blog](https://blog.ericgoldman.org/archives/2024/01/game-on-bright-data-scores-major-victory-in-web-scraping-dispute-with-meta-guest-blog-post.htm)).
  Commentators expect platforms to revise their terms in response. A vendor blog says Meta did so
  in 2025 ([Thunderbit](https://thunderbit.com/blog/is-scraping-facebook-legal)); **unverified**,
  we didn't read the current Facebook Terms. That is a US ruling, and we operate in Vietnam. PDPL
  and Decree 13 still apply to personal data in posts and comments (ingestion spec, "Personal
  data"). Logged-out reading removes the account-ban risk and the clearest terms breach (using an
  account to scrape). It doesn't make the access sanctioned.
- **IP blocking.** Logged out, the limit falls on the address. Authors report login walls served
  as HTTP 200, the "blocked by our security systems" interstitial for datacenter/VPN IPs, and
  per-URL throttles lasting about 15 minutes (tamnd, zaktecs-ai). A block pauses every Facebook
  source behind that address. The Threads egress-identity pool already models this.
- **Breakage.** Doc_ids rotate and Relay variables drift (FaustRen's 1.2.1 fix,
  `SchemaChangedError` in ours). Logged-out allowlists can change without notice. The anonymous
  code paths are days to weeks old.
- **Supply chain.** Same as today for `facebook-gql-scraper` (`requests` only). Avoid tools that
  pull in browsers or `curl_cffi` unless the test shows they're needed.

## 7. Open questions

1. Does logged-out `ProfileCometTimelineFeedRefetchQuery` (or `…FeedQuery` with the SSR cursor)
   return page 2 for our pages, and at what rate before refusal? Section 5's test answers this.
2. Is "Rate limit exceeded" with code 1675004 a permanent allowlist refusal (tamnd) or a temporary
   limit (XD-MHLOO)? This decides exit 4 vs exit 3.
3. Does a residential address behave differently from a VPS? Where would production run?
4. Do public HCMC groups load by numeric id logged out, and for how many requests?
5. Do the current Facebook Terms (2025–2026) explicitly cover logged-out automated collection?
6. Would Page Public Content Access review accept a non-commercial local-news monitor? We haven't
   applied, and business verification is required.
