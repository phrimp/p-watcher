# Spec: Threads discovery (trending, search, tags, feed)

Threads sources that follow **what is being talked about** rather than who is talking: the
posts trending in Vietnam, the hashtags and topics trending with them, and searches the operator
names. Each post goes through the pipeline like any other item, which finds the places it
mentions. Builds on the `threads_user` platform (built: slices T.1, T.2 in
`docs/research/threads-integration.md`; ingestion spec, "Scraper output file").

## Problem Statement

`threads_user` follows accounts we pick: news outlets, district pages. The most useful posts about
the city often come from people we would never pick: a resident posting a flooded street, a
driver posting a crash on a bridge, a crowd at an event. On Threads those posts surface through
what is trending and through the hashtags and topics people attach, not through any account we
could follow.

The operator wants to:
- watch what is trending without naming accounts;
- configure several searches and tags for Threads at once, without one source per keyword;
- know, for each post found, **where** it is about.

Upstream Threads offers no trending-topics list while logged out. It does offer a popular feed
per country, keyword search ("top" and "recent"), tag search, and a topic tag on each post.

## Solution

Two new platforms on the existing Threads scraper and platform module:

- **`threads_search`**: one source holds a **list of queries**. Each query is a keyword search
  (top or recent) or a tag search. Every run reads each query once (one request each) and writes
  every thread found.
- **`threads_trending`**: trending in Vietnam, discovered by the scraper itself:
  1. read the popular "For you" feed for Vietnam;
  2. collect the topic tags its posts carry, counted;
  3. search the most common ones ("trending tags"), plus a list of tags the operator always
     wants;
  4. write every thread found: the feed's and the tags'.

Every post found becomes an inbox item:
- with **no author kept at all**: these are private people;
- with the query or tag that found it, and its topic tag;
- with its engagement, which is how a post trends.

From there the existing pipeline answers "where":
- Understanding finds the **mentions** (streets, bridges, wards, landmarks) in its text.
- The place resolver turns them into **places**.
- A post with no place either joins the city feed or, lacking a location, becomes a context
  request: its replies, once a Threads replies resolver exists, often say where.

Posts not about Ho Chi Minh City are dropped by the quality gate. Old "top" posts are dropped as
stale.

## User Stories

1. As an operator, I want one Threads source to hold several searches, so that I can watch "kẹt xe", "ngập" and "#saigon" without a source per keyword.
2. As an operator, I want each search written as `recent:<words>`, `top:<words>` or `tag:<name>`, so that I choose between newest posts, most popular posts and a hashtag's posts.
3. As an operator, I want a search list validated when the registry loads (known kinds, no empty or duplicate queries, a size limit), so that a typo is reported with the source id instead of failing at 3 a.m.
4. As an operator, I want a trending source for Vietnam that needs no list of keywords, so that the system finds what people are talking about by itself.
5. As an operator, I want the trending source to search the topic tags that occur most in the Vietnam feed, so that "trending" means what is actually popular right now.
6. As an operator, I want to add tags the trending source always searches (`saigon`, `tphcm`, `hochiminhcity`), so that city topics are watched even on days they aren't in the national feed.
7. As an operator, I want a limit on how many trending tags each run searches, so that one run can't spend the whole Threads budget.
8. As an operator, I want discovery sources to share the Threads request budget with the account sources (the egress identity of slice T.3), so that our one address is never pushed past what we set.
9. As an operator, I want a run that spends its budget to stop cleanly and warn which queries it skipped, so that I can tell budget from breakage.
10. As an operator, I want queries read in a rotating order across runs, so that a budget too small for the whole list still covers every query over a few runs.
11. As an operator, I want the trending tags each run found logged as a warning-free stderr summary and recorded with the run, so that I can see what was trending and tune the always-search list.
12. As an operator, I want a blocked request to stop the whole run with exit 3, as for user sources, so that a block is never retried from the same address.
13. As an operator, I want a stale query (Threads changed its internal ids) reported once with the query's name, so that I know to re-harvest rather than chase a dozen errors.
14. As an operator, I want a query that returns nothing to be normal, not a failure, so that a quiet keyword doesn't raise alerts; but a feed that returns nothing is a failure (exit 4), since that is how logged-out access degrading looks.
15. As the data owner, I want no author of a discovered post stored anywhere (no username, id, name, picture or `@user` link), so that private people aren't profiled by us.
16. As the data owner, I want discovered posts to link as `threads.com/t/<code>`, which names no one, so that the URL we store and publish doesn't identify the poster.
17. As the data owner, I want mentions of other people (`@someone`) in a discovered post's text kept only as the pipeline treats any post's text (understanding writes summaries without private names; the publisher removes personal data), so that discovery adds no new path for personal data.
18. As a pipeline maintainer, I want each discovered item to carry which query or trending tag found it and the post's own topic tag, so that rules and figures can tell a "#ngập" find from a "kẹt xe" find.
19. As a pipeline maintainer, I want a post found by two queries in the same run or across runs stored once per source, with engagement updated in place, so that overlap between searches doesn't create duplicates.
20. As a pipeline maintainer, I want the same post found by a trending source and a search source treated as the duplicate detector treats any copy (spread, not an independent source), so that one viral post doesn't look corroborated.
21. As a pipeline maintainer, I want discovery sources registered as `community` or `unknown` trust and `national` scope by default, so that the quality gate wants a city hint and a single anonymous post never confirms a story on its own.
22. As a pipeline maintainer, I want a popular post that is days old to come with its real publish time, so that the gate's stale rule drops it instead of it posing as news.
23. As a resident using the map, I want a post about a flooded street found through "#ngập" to show at that street, so that I learn about it even though no outlet reported it.
24. As a resident, I want a trending post with no clear place to appear in the city feed, not on a wrong spot, so that the map stays trustworthy.
25. As a pipeline maintainer, I want a discovered post with replies but no location to offer its replies as a context target, so that once a Threads replies resolver exists, replies like "ở đâu vậy?" → "cầu Sài Gòn" can place it.
26. As a pipeline maintainer, I want links in discovered posts (an article, another post) offered as context targets as for user sources, so that an article can supply the place a short post leaves out.
27. As an operator, I want the trending source's feed reading capped at two pages, so that it costs a predictable number of requests.
28. As an operator, I want `observe-status` to show discovery sources like any other (last run, items, requests), so that they need no new tooling.
29. As a developer, I want the search list to reach the scraper through the existing contract (repeated `--ref`), so that the job runner, locks and fetch runs stay as they are.
30. As a developer, I want discovery tested on recorded answers with nothing sent to Threads, so that tests are fast and never risk our address.
31. As a developer, I want replay to work over discovered items' payloads like any other platform's, so that a parser fix can be applied to history.
32. As the operator, I want discovery off by default and turned on per source, so that the trial (T.4) can first show whether logged-out reads hold from our address.

## Implementation Decisions

### Platforms and configuration

- **Two new platforms**, served by the Threads scraper program and the Threads platform module:
  - **`threads_search`**: an operator's list of queries;
  - **`threads_trending`**: Vietnam's feed and its trending tags.

  `threads_user` is unchanged.
- **A source's reference may be a list** for platforms that read several queries in one run.
  - Today that is only `threads_search`; every other platform keeps a single string, and a list
    there is a registry error.
  - Each entry is one query:
    - `recent:<words>`: newest posts with the words;
    - `top:<words>`: most popular posts with the words;
    - `tag:<name>`: posts under a hashtag or topic, written without `#`.
  - The registry checks:
    - the kind of each entry;
    - non-empty words;
    - no duplicates (compared case-insensitively);
    - at most 20 queries.
- **The trending source's reference** is the country (`VN`), plus optional settings:
  - **always-search tags:** a list, at most 10;
  - **trending tags searched per run:** default 3, at most 10.

  These are the registry's first platform-specific options. They sit under one optional
  `options` mapping on the source, and the registry validates them per platform; every other
  platform rejects `options`.
- **Defaults the operator is told to use:**
  - `trust: unknown` (`community` when the queries are clearly local);
  - `scope: national`, so that the gate requires a city hint.
- **The job passes the reference and options through the existing contract:**
  - a list reference becomes one `--ref` per entry;
  - options become `--option name=value` pairs.

  The cron line, the lock and the fetch run stay per source.

### The scraper program (new modes)

- **`search` mode:**
  - reads each query with one request:
    - keyword search for `recent:` and `top:`;
    - tag search without the tag page (one request, no counts) for `tag:`;
  - writes every thread found.
- **`trending` mode:**
  1. reads the Vietnam feed, at most 2 pages;
  2. counts the topic tags on the feed's posts;
  3. searches the always-search tags first, then the most common topic tags not already
     searched, up to the per-run limit, one request each;
  4. writes the feed's threads and every tag's threads.
- **Rotation:** search queries and always-search tags are read in a rotating order, starting
  after the last one the previous run read.
  - The cursor stores only that position: JSON with the index.
  - There is no time cursor: search and the feed are ranked by popularity, not time, so the
    inbox's dedupe and in-place engagement updates handle repeats.
- **One run's requests:** at most the budget the egress identity grants (slice T.3). Without it,
  the program's default budget is 3, enough for a trending run of 1 feed page and 2 tags.
- **Each written thread carries its provenance:** the query that found it (`recent:…`, `top:…`,
  `tag:…`, or `feed:VN`) and whether that tag was trending or always-searched. A thread found
  twice in one run is written once, with every query that found it.
- **Exit codes, as for user mode:**
  - a block → 3 at once;
  - a stale query → 1, naming it;
  - an empty Vietnam feed → 4.

  An empty search or tag result is normal, at 0. A stale query on one search doesn't hide the
  others' results: everything read before it is written and ingested (`partial`).
- **The run summary** (stderr, recorded with the fetch run) lists the trending tags found with
  their counts and the tags searched.

### The platform module

- **Raw items for `threads_search` and `threads_trending`:**
  - are built with no author anywhere (already the case for any platform but `threads_user`);
  - links are written as `/t/<code>`;
  - nested posts keep id, code, `/t/` link, text and time;
  - add the post's **topic tag** (name and id, not a person) and the thread's **provenance**.
- **The adapter:**
  - `author_label` is null;
  - the URL is `threads.com/t/<code>`;
  - engagement is as for user sources;
  - the publish time is the post's own.
- **Context offers are as for user sources:**
  - the replies, with the reply count as the hint;
  - each link: a Threads or Facebook post to read, any other page an article.

### Where a post is about

- **No Threads-specific location logic.** Threads gives logged-out readers no geotag (the
  vendored parser has none).
- **The pipeline as it stands finds the places:**
  - the normalizer, with old and new administrative names;
  - understanding: mentions with roles;
  - the place resolver: places, with aliases;
  - the story assembler.
- **The topic tag is kept in the payload** for rules and figures. Using it as a place hint
  (a "Sài Gòn" or "Thủ Đức" topic) is a later pipeline decision, out of scope here.
- **A post with no location and with replies** offers them. The context request ledger asks a
  Threads replies resolver once one exists (slice T.6).

### Budget and safety

- **Shared budget:** discovery sources use the egress identity of slice T.3, so every Threads
  source shares one hourly budget, and a block cools all of them.
- **Prerequisite:** T.3 before discovery is enabled in production.
- **The trial (T.4) adds** one `threads_trending` source and one small `threads_search` source,
  to measure what logged-out discovery returns for Vietnamese queries and how often it is
  blocked.

## Testing Decisions

- **Good tests here check behaviour at the contract**, never the scraper's internals:
  - exit code, output lines, cursor and requests file;
  - inbox rows, ingest errors and context offers;
  - registry errors naming the source and field.
- **Seams**, all existing; none is new:
  1. **The registry:** loading sources with list references and options, and the errors for bad
     ones. Prior art: the registry tests.
  2. **The scraper at its boundary:** the vendored curl session is replaced by a stand-in serving
     recorded answers, and requests go through the real transport and hook. Prior art: the
     `threads_user` scraper tests. Cases:
     - several queries, one request each;
     - rotation across runs;
     - a budget smaller than the list;
     - trending tags chosen from feed topics;
     - always-search tags first;
     - a thread found twice written once;
     - a block mid-list (exit 3, items before it kept);
     - an empty search (0) against an empty feed (4);
     - a stale query.
  3. **The ingest seam:** recorded discovery output → inbox rows in the test Postgres. Prior art:
     the `threads_user` ingest tests. Cases:
     - no author in any column or the payload;
     - `/t/` URLs;
     - provenance and topic in the payload;
     - one row per post across overlapping queries;
     - engagement updated in place;
     - offers.
  4. **The job runner** with the fake scraper: a list reference reaches the scraper as repeated
     `--ref`, and options as `--option`. Prior art: the job runner tests.
- **Fixtures:**
  - The upstream recordings of search and feed answers hold private people's posts. They are
    recorded in the trial into the local (git-ignored) corpus, never the committed one.
  - Committed tests use synthetic answers built from the public-account recordings with the
    search and feed containers' shapes.

## Out of Scope

- A trending-topics list from Threads itself (none exists logged out).
- Using topic tags as place hints in the pipeline.
- A Threads replies resolver (slice T.6), and reading search results' replies.
- Logged-in Threads reads, and the official Threads API's keyword search (needs App Review).
- Ranking or weighting stories by Threads engagement (a signals decision).
- Discovery on other platforms (Facebook search, TikTok trends).
- Choosing the queries and tags: the operator's, in the source registry.

## Further Notes

- **Order of work:** T.3 (shared budget), then the T.4 trial with discovery included, then this
  spec's slices:
  1. registry list references and options;
  2. `search` mode;
  3. `trending` mode;
  4. the platform module's topic and provenance fields.
- **Risks:**
  - search and the feed are the parts of logged-out Threads most likely to change or close;
  - "recent" search returns about 8 posts, so a busy keyword outruns a slow poll;
  - trending tags in Vietnam are mostly entertainment, so the always-search list carries the
    city;
  - search results are private people's posts: the privacy rules above are not optional.
- **Example registry entries** (for the operator; the file is theirs to edit):

  ```yaml
  - id: threads.search.city
    platform: threads_search
    ref: ["recent:kẹt xe", "recent:ngập", "top:TP.HCM", "tag:saigon", "tag:tphcm"]
    interval_minutes: 30
    enabled: false
    trust: unknown
  - id: threads.trending.vn
    platform: threads_trending
    ref: VN
    options: {always_tags: [saigon, tphcm, hochiminhcity], trending_tags: 3}
    interval_minutes: 60
    enabled: false
    trust: unknown
  ```

## Built (2026-11-14)

All four slices of this spec.
- **Registry:**
  - a `threads_search` source's `ref` is a list of up to 20 queries (`recent:`, `top:`, `tag:`;
    the kind in any case, words whitespace-collapsed, a tag's `#` dropped, duplicates refused
    case-insensitively);
  - a `threads_trending` source's `ref` is a country code;
  - `options` (only `threads_trending`): `always_tags` (up to 10), `trending_tags` (0–10,
    default 3);
  - the Rust pipeline's reader ignores both fields.
- **Job:**
  - one `--ref` per query;
  - the options as one `--options` JSON argument rather than `--option name=value` pairs: tag
    names can hold spaces and commas, and JSON needs no escaping rules of its own;
  - both discovery platforms lease the `threads` egress pool;
  - a 600 s timeout: up to 20 requests of 30 s plus spacing, though the budget usually stops a
    run much sooner.
- **Scraper:**
  - `search` and `trending` modes, with the rotation cursor `{"next": i}`;
  - the second feed page is read only when the first has fewer new topics than the run will
    search;
  - a thread found twice is written once, with the query that found it **first** (it is written
    as soon as it is read, so later finds aren't added);
  - `$OBSERVE_THREADS_RECORD_DIR` saves every answer for the trial.
- **Platform module:**
  - discovered threads carry `found_by`;
  - every post carries its topic tag (`id`, `name`);
  - no author on any discovery platform.
- **Tests:**
  - the registry's rules;
  - the job's arguments;
  - both modes at the scraper's boundary, on synthetic search and feed answers built from the
    public-account recording;
  - discovered items through ingest.
- **After review:**
  - a query that fails (other than by a block) still moves the rotation past it, so one
    broken query can't starve the rest;
  - a topic already in the always-search list doesn't use a trending slot;
  - the second feed page comes after the always-search and first-page trending tags, so a
    short budget keeps the city's tags;
  - the scraper checks queries and options with the registry's own rules;
  - a tag has at most 100 characters (the vendored parser's limit).
- **Known limits:**
  - **Story 11:** a successful run keeps only its warning lines, so the trending topics' counts
    are printed but not stored. Which tags were trending is kept in every thread they found
    (`found_by.why = "trending"`).
  - **Story 18:** each thread records the first query that found it, not every one.
  - **Budget order:** with the default budget of 3, the always-search tags take precedence:
    1 feed page and 2 always tags leave no trending search. Give discovery sources a
    budget that fits (the egress account's hourly budget is shared).
  - **Recording:** `$OBSERVE_THREADS_RECORD_DIR` saves whole answers, authors included. That
    is trial-only, against story 15: switch it off after the trial, and keep what it saved in
    the git-ignored local corpus only.
- **Live, 2026-11-14:** search works logged out. The trending mode's feed query fails with an
  "execution error", and the home page no longer preloads a feed (see
  `docs/research/threads-integration.md`, "Trial"), so trending is off until a feed query is found.
  Without the feed, trending can't discover topics; the always-search tags then live in a search
  source as `tag:` queries.
