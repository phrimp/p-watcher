# Spec: Go data-access server (how it is built)

The system spec (`docs/specs/system.md`, "Go data-access server") fixes **what** the server
does: its `/v1` HTTP interface, limits, auth, caching, error codes and role. This spec fixes
**how** it is built: program, packages, libraries, containers, tests and the real data they
run on. Slices are in `docs/specs/implementation-plan.md` (stage 3). Decided 2026-11-13: the
standard library plus pgx; the read-model snapshot committed to the corpus; slice by slice
from 3.1.

## Problem Statement

Clients need a small, fast, read-only HTTP server over the published read model. It must
never see more than the `read` schema, must behave the same in development, tests and
production (containers only), and must be tested on the real read model, not invented rows.

## Solution

One Go module (`server/`), one static binary (`observe-server`) on a distroless image, the
standard library for HTTP, routing and JSON logs, and pgx for Postgres. Every handler reads
`read.*_v1` views with parameterized queries; all city logic stays in the pipeline's views.
Tests call the server over HTTP against the test stack's Postgres, loaded with a snapshot of
the real read model whose times are shifted to the moment of the test.

## User Stories

1. As a client developer, I want every response to be JSON with a stable error code, so that my app handles failures the same way everywhere.
2. As an operator, I want a health endpoint that says whether the database and read model are reachable, so that the container's health and the proxy can rely on it.
3. As an operator, I want the server to log one JSON line per request (method, path, status, duration, request id), so that I can read traffic and failures with `docker compose logs`.
4. As an operator, I want the server to connect as its own login role that can only read the `read` schema, so that a server bug can't reach pipeline internals or raw posts.
5. As an operator, I want every database session of the server read-only, so that even a mistake in a query can't write.
6. As an operator, I want the server's configuration from environment variables and its password from a mounted secret file, so that nothing secret is in the image or repo.
7. As an operator, I want the server to stop cleanly on SIGTERM, finishing requests in hand, so that deploys don't cut responses.
8. As a developer, I want the server's tests to run on a snapshot of the real read model, so that queries are checked on real places and stories.
9. As a developer, I want the snapshot's times shifted to the test's own now, so that the views (which compute liveness from now()) show what they showed at capture.
10. As a developer, I want a fresh database per test from a migrated template, so that tests run in parallel and never see each other's rows.
11. As a developer, I want the Go toolchain, module cache and build cache in containers and volumes, so that no host Go is needed and rebuilds stay fast.
12. As the data owner, I want the committed snapshot to hold only what the read views can show, so that no raw post or private name enters the repo.

## Implementation Decisions

### Program and packages

- `server/cmd/observe-server`: `serve` (the default) and `health` (the container health
  check: a GET of its own `/v1/health`, exit 0 on 200).
- `server/internal/config`: the settings from the environment, checked at start.
  - `OBSERVE_SERVER_ADDR` (default `:8080`)
  - `DATABASE_SERVER_URL` (required; the login role `observe_server`)
  - `DATABASE_SERVER_PASSWORD_FILE` (optional; the mounted secret)
  - `OBSERVE_SERVER_DB_CONNS` (default 8)
- `server/internal/db`: the pool. Every session is read-only
  (`default_transaction_read_only`), with a statement timeout so one slow query can't hold
  a connection.
- `server/internal/api`: the HTTP handler. It holds the routes, the error format, the
  request log and panic recovery, and later each query. Handlers take a small `Querier`
  interface (pgx's pool satisfies it).
- `server/internal/testdb` (tests only): a template database migrated with dbmate, one
  copy per test, the server's login role, and the snapshot loader.

### Libraries

- **The standard library:**
  - `net/http`, with method and path patterns
  - `log/slog` for JSON logs
  - `encoding/json`
- **`github.com/jackc/pgx/v5`** (pool, typed rows). This is the one outside dependency,
  pinned in `go.mod`/`go.sum`.
- No router, ORM or middleware framework. CORS, rate limits, ETags and the short cache
  (3.6) are small handlers of our own.

### Interface rules shared by every slice

- **Errors:** `{"error": {"code": "<code>", "message": "<for people>"}}`.
  - The codes are those of the system spec: `bad_request`, `area_too_large`, `not_found`,
    `unauthorized`, `rate_limited`, `unavailable`.
  - An unknown path is `not_found` (404).
  - A known path with another method is `bad_request` (405).
  - A panic or a database failure is `unavailable` (500 or 503), with the cause logged and
    never sent.
- **Health** (`GET /v1/health`, no key):
  - 200 `{"status": "ok", "database": "ok"}` when the database answers and the read views
    exist;
  - otherwise 503 `{"status": "unavailable", "database": "unavailable"}`.
- **Headers:**
  - `Content-Type: application/json; charset=utf-8`
  - `X-Content-Type-Options: nosniff`
  - a request id (`X-Request-Id`, taken from the proxy when it sends one), logged with
    the request.

### Map area (slice 3.2)

`GET /v1/map?bbox=west,south,east,north[&groups=a,b][&categories=g/a,g/b][&since=RFC3339][&zoom=z]`
returns a GeoJSON FeatureCollection with three extra members:
- `mode`: `places` or `clusters`;
- `query_bbox`: the box asked about. GeoJSON's own `bbox` would claim the features'
  extent, and an area can reach in from outside the box;
- `truncated`: true when places were cut at 500.

Every time is in UTC. The answer comes from one query, so it shows one moment of the read
model.

- **Filters:**
  - `groups` and `categories` (slice K.7, `docs/specs/categories.md`, "Server API"):
    neither is news only; categories are full ids (`classified/rental`) from the published
    list (`read.categories_v1`), each implying its group; the 8 bare news names are still
    accepted for one release, with a `Deprecation` header. Answers carry the full id and
    the group;
  - `since`: stories last updated at or after the given time.
  - A place shows only when it has a story that passes them.
- **Places mode:**
  - **Place features:** a point, with `type: place`, `place_id`, `kind` (point or area),
    `radius_m` (areas), `name`, `address`, `story_count`, and `stories`: the 5 newest of
    the selection, each with id, category, group, state, summary, last update and expiry (`expires_at`, for
    clients to drop it in time; segments carry it too).
  - **Which places:**
    - a point inside the box, tested flat as the box is drawn;
    - or an area whose radius reaches into it.
  - **Segment features:** a LineString per story with a segment crossing the box, with
    the story's fields.
  - **Order:** places newest story first, at most 500, then segments.
- **Clusters mode:** used when the box is over 400 km², or `zoom` is below 12.
  - The box is cut into an 8 × 8 grid.
  - Each cell holding places is one Point feature (`type: cluster`) at its places' mean,
    with `places`, `stories` (distinct) and `categories` (stories per category, keyed by
    full id: a category added to the list is counted with no server change).
  - Places count by their point; segments aren't drawn.
- **Limits:**
  - a box over 25,000 km² is `area_too_large`;
  - a malformed or out-of-order bbox, an unknown group or category (`flagged` included),
    a bad `since` or a zoom outside 0–22 is `bad_request`;
  - queries are bounded at 3 s, and a failure is `unavailable` (503), logged.

### Place and story (slice 3.3)

"Near a spot" (`GET /v1/near`) was built here and dropped on 2026-11-14: the map
already shows every story in view, so tapping a spot added nothing.

- **The story object:** every answer below uses the same story object:
  - `story_id`, `category` (the full id, `group/name`), `group`, `state`, `summary`;
  - the times `first_seen`, `last_updated` and `expires_at`;
  - the counts `sources`, `official` and `spread`;
  - `places`: each with `place_id`, `role`, `kind`, `name`, `address`, `point` [lng, lat]
    and `radius_m`;
  - `segment`: a GeoJSON line, or null;
  - `links`: the sources, each with title, url, label and time.
- **Place detail:** `GET /v1/places/{id}[?groups=a,b]` returns `{"place": {...,
  "live_stories": n}, "stories": [...]}`.
  - The stories are its live stories of the groups asked for (news without `groups`; no
    `categories` here), newest first, at most 100; `live_stories` counts them all.
  - Both come from one query, so they always agree.
  - A place with no live story of those groups is `not_found`.
- **Story detail:** `GET /v1/stories/{id}` returns `{"story": {...}, "history": [{"kind",
  "at"}]}`.
  - The history is the story's changes (new, updated, removed) from
    `story_changes_v1`, oldest first. The read model doesn't record the state at each
    change, so the history gives kinds and times, not states.
  - It takes no `groups`: any live story of a published group is given. A story not live,
    or of a group never published (`flagged`), is `not_found`; an id that isn't a number
    is `bad_request`.
- **Live places once per query:** the live places are read once per query (a
  materialized CTE).
  - The view works out every live story, so it is never called per row.
  - Even so, each request works out the live stories about twice: the places view, and
    the stories view itself.
  - The short cache (3.6) is what bounds this under load.
- **Other methods:** any method but GET on a route's path is `bad_request` (405).

### City feed and hot areas (slice 3.4)

- **City feed:** `GET /v1/feed[?groups=a,b][&categories=g/a,g/b][&cursor=c][&limit=n]`
  returns `{"stories": [...], "next_cursor": "..." | null}`.
  - The stories are `read.city_feed_v1`'s: live stories with no site or segment, of the
    selection (as the map's), as story objects, newest first (`last_updated`, then id).
  - `limit` defaults to 50 and may go up to 100.
  - **The cursor:** opaque to clients. Inside, it is the page's last story's update time
    (microseconds) and id, versioned (`v1:`).
  - **Paging is by position,** not by offset: each story comes exactly once while the
    feed doesn't change. A story updated meanwhile moves to the top, and changes since
    (3.5) tells clients about it.
  - A cursor this server didn't give is `bad_request`, including a well-formed one
    whose time is outside 2000–2100.
- **Hot areas:** `GET /v1/hot[?bbox=w,s,e,n]` returns a GeoJSON FeatureCollection, with
  `query_bbox` when a box was given, hottest first.
  - Each cell is a polygon with `type: hot_area`, `heat`, `state` (hot or cooling) and
    `updated_at`.
  - With a box, only the cells touching it.
  - The box is checked as the map's is, with no area limit: there are at most a few
    cells.
  - Cells carry no id: the read view gives only their geometry. To decide if clients
    need to follow a cell across answers.

### Changes since (slice 3.5)

`GET /v1/changes[?cursor=c][&limit=n][&groups=a,b]` returns `{"changes": [...],
"next_cursor": "...", "more": bool, "reset": bool}`.

- **Groups** (no `categories` here): news without `groups`. A changed story live but
  outside the groups asked for comes as `removed` (a replay may have moved it to another
  group); a client that never held it ignores that.

- **Without a cursor:** no changes, only where they start: the last change past any open
  gap (below). A client takes one *before* it loads, so nothing changed during the load
  is lost. It may be given changes it already has, which is harmless.
- **With one:** the stories changed after it, from `story_changes_v1`'s recorded changes,
  a page of `limit` changes at a time (default 50, at most 100). `more` says another page
  waits.
  - Each changed story comes once per answer, oldest change first, as `removed` (no
    longer live), or `new` / `updated` with the story object as it is now.
  - A story may come again in a later answer. Applying changes is idempotent, so that is
    harmless, and clients treat new and updated alike.
- **Expiries** aren't recorded changes. Clients drop a story once its `expires_at` has
  passed, as the read model's design says; the map's story briefs carry `expires_at`
  for this.
- **The cursor:** opaque, `c1:<change id>:<issued unix seconds>` in base64url.
  - Ids give the order, but a transaction holding a lower id can commit after a higher
    one is read, and a change's time isn't its commit time. So the cursor stops at a gap
    in the ids:
    - the changes past the gap are given, and given again next time;
    - `more` is false while held;
    - a gap whose next change is over 10 minutes old is taken as a rolled-back write,
      and passed.
  - These cursors get `reset: true` with a fresh cursor (reload):
    - one issued more than 7 days (less an hour) ago: the kept changes may not reach it;
    - one past the highest change (after a restore).
  - A malformed or future-dated cursor is `bad_request`.
- **Cost:** each poll works out the live stories and places. The short cache (3.6) is
  what bounds this.

### Groups and categories (slice K.7)

`docs/specs/categories.md`, "Server API", and its "Built so far (slice K.7)".

- **`GET /v1/categories`** returns `{"categories": [{"id", "group", "label_vi",
  "label_en", "colour", "shown_by_default"}]}`: `read.categories_v1`, in the
  configuration's order (`position`). `flagged` categories are never in it. No parameters.
- **The list** is read from the read model and kept for the cache interval
  (`OBSERVE_SERVER_CACHE_SECONDS`; with none, read on every request that needs it). One
  read at a time: requests needing it meanwhile wait for that read, each only as long as
  its own context. A read that fails while a list is held keeps that list (logged); with
  none held, the request is `unavailable`.
- **The selection** (map, clusters, feed: `groups` and `categories`; place detail and
  changes: `groups` only): neither parameter is `news`; a named category implies its group
  and narrows it (every category of the groups named with no category named, plus the
  categories named). Groups are the published three; categories must be in the list.
- **Bare ids:** the 8 news names of before the groups (`traffic`) are read as `news/*` for
  one release, answered with `Deprecation: @1795824000` (2026-11-28; RFC 9745), which CORS
  exposes. A news category added since has only its full id.
- **Stored bare:** a category stored without a group (the 2026-11-13 snapshot) is answered
  as `news/<name>`; the group is read from the id.

### Keys, CORS, limits and cache (slice 3.6)

- **Settings:** environment variables, which Compose takes from `.env`. Each is checked
  at start, and the server won't start on a bad one.
  - `OBSERVE_SERVER_API_KEYS`: `app=<hex SHA-256 of the key>`, comma-separated. Only
    hashes are configured. `observe-server new-key` prints a new key (for the app) and
    its entry (for `.env`).
  - `OBSERVE_SERVER_CORS_ORIGINS`: web origins, e.g. `https://map.example.vn`.
  - `OBSERVE_SERVER_RATE_PER_KEY` (default 600) and `OBSERVE_SERVER_RATE_PER_ADDRESS`
    (default 120): requests a minute.
  - `OBSERVE_SERVER_TRUSTED_PROXIES`: CIDRs whose `X-Forwarded-For` names the client.
  - `OBSERVE_SERVER_CACHE_SECONDS`: default 20; 0 to 60.
- **Order:** every request passes, in turn:
  1. CORS;
  2. the API key (a refusal costs nothing, so it spends no one's allowance);
  3. the client address's limit;
  4. the key's limit;
  5. the parameters;
  6. the cache.

  Health needs no key and isn't cached, but is limited per address: it reads the
  database.
- **Keys:** the key goes in the `X-Api-Key` header.
  - A missing or unknown key is `unauthorized` (401), on every path but health,
    including unknown ones.
  - With no key configured, every data request is unauthorized, and a warning is logged
    at start.
- **CORS:**
  - **Preflight:** a browser's preflight (OPTIONS) needs no key and gets 204. For a
    configured origin it carries `Access-Control-Allow-Origin` (that origin), methods
    `GET`, headers `X-Api-Key` and `If-None-Match`, and max age 600.
  - **Answers to our origins:** they carry `Access-Control-Allow-Origin`, and expose
    `ETag`, `X-Request-Id`, `Retry-After` and `Deprecation` (slice K.7).
  - **Other origins** get no CORS headers.
  - Every answer has `Vary: Origin`.
- **Rate limits:** a token bucket per client address and per key, refilled evenly over
  the minute. Past it: `rate_limited` (429) with `Retry-After` in seconds.
  - **The address:** the connection's. Behind a trusted proxy, it is the last
    `X-Forwarded-For` hop, over every header line, that isn't a trusted proxy.
    - IPv4 written as IPv6 counts as IPv4.
    - An IPv6 client counts by its /64.
  - Buckets idle a minute are forgotten (they are full again).
  - **Design decisions:**
    - Limits are per server instance (in memory). Several instances multiply them.
    - A browser app's key is public (it ships in the page). Anyone can spend its
      per-key allowance, so for web traffic the per-address limit is the real guard,
      and the web app's per-key limit should be set with that in mind.
    - Once the proxy exists, `OBSERVE_SERVER_TRUSTED_PROXIES` must name it. Without
      it, every client counts as the proxy's single address.
- **ETags and the cache:**
  - **ETags:** every 200 carries an ETag (a hash of the body). An `If-None-Match` that
    names it gets 304 with no body.
  - **The cache:** with a TTL, a 200 is kept per query (path and parameters, sorted) and
    given again until it expires.
    - **Bounds:** at most 10,000 entries and 64 MB, with expired entries swept once a
      TTL.
    - **Concurrent misses** of one query wait for the first, so they ask the database
      once.
    - **Unknown parameters** are refused (`bad_request`), so variants can't fill it.
  - **Headers:** `Cache-Control: private, max-age=<TTL>`, or `private, no-cache` with no
    TTL.
  - **Not cached:** errors.
  - **Shared across keys:** every app sees the same read model.
- **govulncheck** runs in the test stack (`make test-go`), against the Go vulnerability
  database.

### Database role

- The server logs in as `observe_server`, a member of `read_reader`, created by `db-init`.
- `read_reader` has SELECT on the `read` schema only.
  - It holds EXECUTE on the pipeline's `*_at(at)` functions the views are built on, so
    the views can call them.
  - It has no usage of the `pipeline` schema, so it can't call them directly, at another
    time. A test checks this.
  - Handlers use only the views.
- Writing is refused twice:
  - the role has no write grant, nor CREATE on any schema, even in a transaction that
    asks to write;
  - and every session is read-only.

### Containers

- `server/Dockerfile`, with three stages:
  - **`dev`:** Go 1.27 pinned by digest, plus dbmate, for tests and `go mod tidy`.
  - **`build`:** a static binary (`CGO_ENABLED=0`).
  - **`runtime`:** distroless static, nonroot, pinned by digest.
- **The `server` service:**
  - networks `data` and `edge`; no host port (the proxy comes later);
  - its password as a secret;
  - read-only, all capabilities dropped;
  - a health check through `observe-server health`.
- **`test-go` in the test stack** runs `gofmt -l` (must be empty), `go vet`, and
  `go test ./...`. The module and build caches live in named volumes outside the stack.
- **Make targets:**
  - `make test` runs it with the others;
  - `make test-go G=<go test args>` runs it alone;
  - `make go-tidy` updates `go.mod`/`go.sum` in a container, and `make go-fmt` formats;
  - `make server-up` builds and starts the server.

### Snapshot

- **Capture:** `make read-snapshot DATE=<yyyymmdd>` (`scripts/read-snapshot.sh`; psql
  inside the postgres container) writes `corpus/snapshots/read-<date>/`:
  - **What it holds:** only what the views show, column by column, read in one
    repeatable-read transaction:
    - the published items: story, link title, url, label, time; the summary only on each
      story's first item (the one the views show); source and trust (the table's own
      checks);
    - their stories: category, state, times, counts (never their own summary);
    - the mentions that place a story (resolved, not a reference): item, role, place;
    - those places: kind, point, radius, name, address;
    - the hot areas and story changes;
    - a `snapshot.yaml` with the capture time and the views' row counts at capture.
  - **Checked before committing:** every summary, title and label is scanned for
    phones, plates and emails, and the community summaries are read for private names.
    Anything doubtful goes to the local corpus instead.
- **Load:** the loader (Go tests) works in four steps:
  - stands in minimal inbox and state rows for the foreign keys (no text), from the
    published items;
  - inserts the rows with `jsonb_populate_record`, filling the columns left out with
    neutral values;
  - shifts every timestamp column of the loaded tables by (now − captured_at);
  - the views then give `snapshot.yaml`'s counts.

## Testing Decisions

- **Main seam:** HTTP against a real Postgres + PostGIS in the test stack, as the system
  spec agreed. A test starts the handler on `httptest`, connected as the server's login
  role, and checks only what a client sees (status, JSON, headers).
- **Real data:** the committed snapshot (`corpus/snapshots/read-20261113`, captured from
  the live read model on 2026-11-13). Expected values are checked by hand against it.
- **Role isolation** is tested through the login role itself:
  - reading `read` works;
  - reading `pipeline` or `ingest` tables is refused;
  - writing is refused.
- **No mocks of the database.** A database that can't be reached is a real closed port.
- **Prior art:**
  - the Rust pipeline's test harness (`pipeline/tests/common`): a template per binary,
    a copy per test, role pools;
  - its stand-ins on local ports.

- **Not tested in 3.1:**
  - SIGTERM handling;
  - the real `observe_server` role made by `db-init`. Tests make `observe_server_test`
    the same way, as a login member of `read_reader`; the live server checked
    `observe_server` on 2026-11-13.
- **Networks:**
  - containers.md puts every part that talks to Postgres on `data`, so the server shares
    `data` with `ingest-cron`. Its story 29 ("a network without the scrapers'
    internet-facing jobs") holds only for `edge`;
  - neither network is internal yet.

  Both are to settle with the proxy and the hosting decision.

- **Built so far (slice 3.2):** the map area as above, tested on the snapshot:
  - **Central box:** Bến Thành and the river bank gives its 6 places by hand. Xuân Hòa
    comes in through its radius. The metro station's story 223 and the river bank's
    segment (story 123) are there.
  - **Filters:** Bình Quới's two stories split by category, and a `since` drops the
    November 10 stories.
  - **City-wide box:** gives clusters covering all 31 places, with 14 in the central
    cell.
  - **Bad queries:** each gets its code.

- **Built so far (slice 3.3):** place and story detail, tested on the snapshot:
  - **Place and story detail** give their sources, history and segment, with
    `not_found` for an unknown place and an expired story.

- **Built so far (slice 3.4):** the city feed and hot areas.
  - **Feed, tested on the snapshot:** paging by 10 gives all 44 city-wide stories
    exactly once, in 5 pages, newest first (250, 246, 247, 243…), in the same order as
    one page. Each category paged by 3 gives its count (4 community, 13 infrastructure,
    6 notice, 21 other). Two stories given the same update time page by id across a
    page boundary. Bad and out-of-range cursors and bad limits are refused.
  - **Hot areas:** none was ever hot in the soak, so the snapshot gives an empty answer.
    The cells' shape is checked with one scenario row: the Hàng Xanh cell of the
    signals test (slice 2.10). Its polygon is 106.70–106.72 × 10.80–10.82, by hand,
    with a cooling cell beside it and box filtering.

- **Built so far (slice 3.5):** changes since, tested on the snapshot.
  - **A day's replay:** a client loads the whole city as of 2026-11-12 02:24 UTC (the
    feed, and the map in 36 tiles of 0.15°: 62 stories). A day then passes in the
    database (`testdb.Advance`), with one scenario update during it: story 182 confirmed
    by one more source. The snapshot's rows are end-of-day, so without it no live
    story's content would change.
  - The client replays the changes in pages of 5, seeing new and updated ones, and drops
    what expired. It then holds exactly what a fresh load at the capture gives (65
    stories, with the same state, summary and times).
  - **Gaps:** a change past an open gap is given while the cursor waits. The late write
    then comes, and each is given once. A gap never closed is passed after 10 minutes,
    and a cursor ahead of every change is reset.
  - **Old and forged cursors** reset or are refused.

- **Built so far (slice K.7):** groups and categories in every route, and
  `GET /v1/categories`; see the categories spec's "Built so far (slice K.7)". The tests
  load the snapshot with a groups fixture on top (`read-20261113-groups`, an overlay:
  `overlay.yaml` names its base).

- **Built so far (slice 3.6):** keys, CORS, rate limits, ETags and the cache, tested on
  the snapshot:
  - **Keys:** with no key or an unknown one, every path is unauthorized; health is open.
    With no keys configured, nothing but health answers.
  - **CORS:** the preflight (no key) and GET for our origin, nothing for another origin,
    and a key needed for an OPTIONS that isn't a preflight.
  - **Refusals:** requests without a key spend no allowance, and an unknown parameter is
    refused.
  - **Client addresses** (unit): forged `X-Forwarded-For` lines, a trusted proxy,
    IPv4-mapped and IPv6 /64.
  - **Rate limits:** a key's fourth call in a minute (limit 3) gets 429 with
    Retry-After. A second key from the same address gets its own allowance, until the
    address's 5 run out. A minute later calls answer again. Retry-After is exact (30 s
    at 2 a minute). Health is limited per address.
  - **Cache:** ETag and 304. Within 20 s the cached answer stands after the read model
    changed, the same query in another order hits the same entry, and after 20 s the
    new answer comes with a new ETag. A cached answer keeps its request id and takes a
    weak If-None-Match.
  - **Clock:** the limiter and the cache run on a test clock.

## Out of Scope

- The proxy with TLS and the hosting provider (before the stage 3 exit run).
- Response compression (the proxy's job).

## Further Notes

- **Built so far (slice 3.1):** the skeleton above:
  - config, the read-only pool, health, the error format, request logs and panic
    recovery, graceful shutdown;
  - the image, the `server` service, the Go test stack;
  - the snapshot, captured and committed, with its loader.
