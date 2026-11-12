# Spec: System design (v0.4): city information platform

Status: ready for implementation · 2026-11-06
Terms: see `GLOSSARY.md`. This supersedes `docs/design-v0.3.md`. Detailed specs for two
of the parts:
- `docs/specs/ingestion.md`: sources → inbox
- `docs/specs/pipeline.md`: inbox → read model

This document fixes how the parts fit together and specifies the **Go data-access
server**, which the other two specs leave out.

## Problem Statement

We want to collect useful, current information about Ho Chi Minh City from many public
sources, and serve it to a mobile app and a website. The original use case: **a user
picks a spot on the map and immediately sees the latest information about it.**

The prototypes (v0.1 route watcher, v0.2 event map) proved parts of the idea, but they
were a single Python program coordinating through files, with no clear ownership of
data, no way for a client app to access anything, and no way to scale to more sources
or more users.

Two specs now cover ingestion and the pipeline. Without a system design:
- it's unclear which part owns which data
- clients have no defined way to read anything
- nothing protects the pipeline's internals from client needs, or the other way round
- deployment and operation are undefined

## Solution

Four parts, connected only through Postgres (with PostGIS), each owning its own data:

```
sources.yaml ─▶ [Ingestion]  cron job per source: scraper → parser → adapter ─▶ ingest schema (inbox)
                                                                                     │
                [Pipeline]   stage workers + decision engine ◀───────────────────────┘
                     │        writes pipeline schema; signals write back hot_until / context requests
                     ▼
                [Read model] versioned views in the read schema (live places, stories, city feed, hot areas)
                     │
                [Go data-access server]  read-only HTTP JSON for clients ─▶ mobile app, website
```

- **Clients** talk only to the Go data-access server.
- **The Go server** reads only the published read model.
- **The pipeline** reads only the inbox. Its signals module is the one sanctioned
  write-back into ingestion.
- **Ingestion** writes only the inbox and its own bookkeeping.

Each part can be changed, redeployed or scaled without touching the others, as long as
its published interface (inbox envelope, read views, HTTP endpoints) stays compatible.

## User Stories

### City resident (mobile app or website)

1. As a resident, I want to tap a spot on the map and see the latest stories within a few hundred metres, newest first, so that I know what's happening there right now.
2. As a resident, I want to see every live story in the part of the map I'm looking at, so that I can scan my area or my route.
3. As a resident, I want pins grouped into clusters when I zoom out, so that the city view stays readable.
4. As a resident, I want to filter by category (incidents, traffic, utilities, notices, weather, infrastructure, community), so that I see only what I care about.
5. As a resident, I want ads and low-value items hidden by default, so that the map is useful without settings.
6. As a resident, I want each story's state, its number of independent sources, and whether an official source confirmed it, so that I can judge how far to trust it.
7. As a resident, I want links to the original posts and articles, so that I can check the source.
8. As a resident, I want a city feed of news without a specific place, so that city-wide warnings and rule changes reach me.
9. As a resident, I want to see which areas are currently busy, so that I notice developing situations.
10. As a resident, I want the app to refresh with only what changed since my last view, so that updates are quick and use little mobile data.
11. As a resident, I want to see how long ago each story was last updated, so that I know how fresh it is.
12. As a resident, I want no personal data (phone numbers, plates, private names) shown, so that using the app doesn't expose anyone.
13. As a resident, I want Vietnamese text shown as published, with category labels in Vietnamese, so that it reads naturally.

### Client developer (mobile and web)

14. As a client developer, I want a versioned HTTP JSON interface (v1), so that app releases don't break when the backend changes.
15. As a client developer, I want map results as GeoJSON, so that standard map libraries can render them directly.
16. As a client developer, I want a bounding-box query with optional categories and a since-time, so that the map loads exactly the visible area.
17. As a client developer, I want a point-and-radius query, so that "tap a spot" is a single call.
18. As a client developer, I want place and story detail queries, so that popups and detail screens load on demand.
19. As a client developer, I want a city feed with cursor paging, so that infinite scroll works.
20. As a client developer, I want an incremental "changes since" query returning updated, new and removed stories, so that clients sync cheaply.
21. As a client developer, I want ETag support, so that unchanged responses cost almost nothing.
22. As a client developer, I want clear error responses with codes (bad bbox, area too large, rate limited, unauthorized), so that the app can handle them.
23. As a client developer, I want a per-app API key, so that our apps can use the backend and others can't misuse it.
24. As a client developer, I want CORS allowed for our web origins, so that the website can call the server directly.
25. As a client developer, I want server-side clustering when the box is large, so that the client never receives thousands of pins.
26. As a client developer, I want documented limits (maximum area, page sizes, rate limits), so that I design within them.

### Operator

27. As an operator, I want each part to use its own database role, limited to its own schema, so that a bug or compromise in one part can't damage another's data.
28. As an operator, I want the Go server's role to read only the published views, so that clients can never see pipeline internals or raw posts.
29. As an operator, I want one ordered set of database migrations for all schemas, applied before deploys, so that the schema is always in a known state.
30. As an operator, I want the read views versioned, so that the pipeline and the server can be deployed independently.
31. As an operator, I want health endpoints and status commands for every part, so that I can see at a glance what's working.
32. As an operator, I want structured logs from every part, so that problems can be searched and correlated.
33. As an operator, I want every part to run in a container, on one host to start, so that what we test is what we deploy, and the system stays cheap and simple until load requires more.
34. As an operator, I want secrets (cookies, service account, database passwords, API keys) kept out of the repo and out of tables, so that leaks are limited.
35. As an operator, I want the server to keep responses fast under load with short-lived caching, so that popular areas don't hammer the database.
36. As an operator, I want rate limits per API key and per client address, so that one client can't exhaust the server.
37. As an operator, I want to measure time from a post's publication to its appearance in the read model, so that we know how "fast" the system really is.
38. As an operator, I want backups of the database with the inbox's 30-day payload retention respected, so that we can recover without keeping raw data forever.

### Data owner / compliance

39. As the data owner, I want personal data removed before anything reaches the read model, so that every client gets the same protection.
40. As the data owner, I want raw posts kept for 30 days only and derived data kept as long as needed, so that we meet data-minimisation duties.
41. As the data owner, I want map display and place data handled in line with Google's terms before any public launch, so that the service isn't at risk.

## Implementation Decisions

### Parts and their ownership

| Part | Language | Runs as | Writes | Reads |
|---|---|---|---|---|
| Ingestion | Python ingest runner; scrapers in any language | one cron job per source, plus cron sync, in the `ingest-cron` container | `ingest` schema | `sources.yaml`, `ingest` |
| Pipeline | Rust (`docs/specs/pipeline-rust.md`) | long-running stage workers in the `pipeline` container, plus commands through `pipeline-ops` | `pipeline` schema; `read` views (via the publisher); `ingest.source_state.hot_until` and `ingest.context_requests` (signals only) | `ingest.raw_items`, `pipeline` |
| Go data-access server | Go | long-running HTTP server in the `server` container | nothing | `read` views only |
| Postgres + PostGIS | — | one database, three schemas | — | — |

- **One database, three schemas** (`ingest`, `pipeline`, `read`), with one role per
  part:
  - the ingestion role may write `ingest` only
  - the pipeline role reads `ingest.raw_items`, writes `pipeline`, owns the `read`
    views, and may update only `hot_until` and insert `context_requests` in `ingest`
  - the server role may only read the `read` schema
- **Migrations:** one ordered migration set in the repo for all three schemas, applied
  as a separate step before deploying any part. The migration tool is still to be chosen.
- **Versioned interfaces between parts:**
  - the inbox envelope (`schema_version`)
  - read views named with a version suffix, kept side by side during a change
  - the HTTP interface under `/v1`

### Read model views (owned by the pipeline's read model publisher)

Built in slice 2.11 as versioned views: `read.live_stories_v1`, `read.city_feed_v1`,
`read.live_places_v1`, `read.hot_areas_v1`, `read.story_changes_v1`.

| View | Contents |
|---|---|
| `live_places` | place id, kind (point / area), geometry, name, address, live story count, newest story's category / state / updated time |
| `live_stories` | story id, category, state, summary (scrubbed), first seen, last updated, expires at, independent source count, official confirmation, spread count, place ids with roles, segment geometry when present, source links (title, url, outlet label, time) |
| `city_feed` | live stories with no site or segment, the same fields as `live_stories` |
| `hot_areas` | cell geometry, heat, state (hot / cooling), updated time |
| `story_changes` | story id, change kind (new / updated / removed), changed at. Used for incremental sync, kept for 7 days |

Liveness, lifetimes, scrubbing and category filtering for ads are applied before or
inside these views. The server repeats none of those rules.

### Go data-access server

**Interface (HTTP JSON, `/v1`, read-only):**

| Query | Inputs | Returns |
|---|---|---|
| Map area | bbox, categories (optional), since (optional), zoom (optional) | GeoJSON FeatureCollection: place points/areas with a short story list, segment lines. When the box is large or the zoom low, grid clusters with counts per category |
| Near a spot | lat, lng, radius (max 2 km), categories | stories near the point, ordered by recency then distance, with their places |
| Place detail | place id | place and all its live stories with source links |
| Story detail | story id | story with places (roles), state history, sources |
| City feed | categories, cursor, limit | stories without places, newest first, cursor paging |
| Hot areas | bbox (optional) | hot / cooling cells with heat |
| Changes since | cursor (from a previous response) | new, updated and removed story ids with their current summaries, plus the next cursor |
| Health | none | ok and database reachability. No key required |

**Limits:**
- maximum bbox area (e.g. about 400 km²; larger areas return clusters only)
- maximum page size 100
- radius up to 2 km
- documented rate limits per API key and per client address

**Auth:** an API key per client app in a request header, kept hashed in server
configuration. Health needs no key. CORS is allowed only for configured web origins.

**Caching:** responses carry ETags. A short in-memory cache (~15–30 s) per normalized
query, because the read model changes at pipeline speed, not request speed.

**Errors:** JSON with a stable code: `bad_request`, `area_too_large`, `not_found`,
`unauthorized`, `rate_limited`, `unavailable`. No database details ever reach clients.

**Spatial work:** done by PostGIS in the views and queries (bbox intersection, distance
ordering, grid clustering). The server only builds parameterized queries and shapes
responses.

**Statelessness:** the server keeps no state beyond its short cache, so several
instances can run behind a proxy when needed.

### Deployment (start)

**Every part runs in a container, in development, tests and production.** The host needs
only Docker, the repo, the secrets files and the mounted configuration. Images, Compose
stacks, networks, volumes and the cron container are specified in
`docs/specs/containers.md`.

- **Hosting:** one host running Compose: Postgres + PostGIS, one-shot `migrate` and
  `db-init`, `ingest-cron`, `ops`, `backup`, `pipeline`, `server`, `proxy` with TLS, and
  `web`. Only `proxy` publishes ports.
- **Configuration:**
  - a mounted `config` directory: `sources.yaml` (ingestion), quality configuration and
    seed rules (pipeline)
  - environment variables set per service by Compose: database URL for that service's
    role, keys and origins
- **Secrets:** a host folder mounted read-only per service, plus per-role database
  passwords. None of them in images, the repo or tables.
- **Logs:** structured JSON lines to stdout and stderr, read through `docker compose
  logs` with rotation limits, including the source id, item version or story id where
  relevant.

### Freshness target

- **Tier-1 sources:** publication → read model in ≤ 15 min when rules or an LLM decide.
  When a human reviews, review delay comes on top.
- **Measurement:** the pipeline records publication-to-publish time per story, and
  `pipeline metrics` reports it.

### Data retention

| Data | Kept |
|---|---|
| inbox raw payloads | 30 days (envelopes longer) |
| pipeline outputs and stories | 90 days, then aggregated |
| `story_changes` | 7 days |
| golden set and examples | kept (labelled training data) |
| backups | nightly, keeping 14 days |

## Testing Decisions

- **A good test calls a part through its published interface (HTTP for the server,
  inbox for the pipeline, scraper output for ingestion) and checks only what the next
  part or client sees.** Expected values are hand-checked fixtures, not re-computed by
  the test.
- **Seams under test for this spec** (to confirm with the user):
  1. **Go data-access server (main seam for this spec):**
     - HTTP requests against a real Postgres + PostGIS in the test stack, whose `read` schema is
       filled with fixture rows.
     - Covers every query, clustering on large boxes, radius ordering, paging,
       changes-since cursors, ETags, auth, CORS, limits and error codes.
     - Also checks that the server role can't read outside the `read` schema.
  2. **One end-to-end smoke path:**
     - A saved scraper output for one RSS source goes through the ingestion job →
       pipeline (with scripted fallback answers and recorded Places candidates) →
       server HTTP query near the story's place.
     - Proves the parts connect through their schemas and roles. It's one path, not
       a matrix.
- **The ingestion and pipeline seams** are defined in their own specs and aren't
  repeated here.
- **Prior art:** none in Go yet. The Python prototype's tests (in git history at `d2c4ae5`) show the
  inputs-in, outputs-asserted style. All tests run in the containerized test stack with
  its throwaway database (`docs/specs/containers.md`).

## Out of Scope

- Client apps' screens and map rendering (mobile and website).
- Map tiles and the choice between Google Maps and OSM tiles for public use. That's
  a decision before any public launch (Google's terms require Places results to be
  shown on a Google map).
- User accounts and personalization: saved places, followed areas, push alerts.
- Push or streaming updates (server-sent events, websockets). Clients use "changes
  since" polling in v1.
- An admin web interface. Operators use the CLI status, review and rules commands.
- Multi-city support. The design keeps the city in configuration, but only HCMC is
  in scope.
- Horizontal scaling beyond one host.
- Everything already in the ingestion and pipeline specs.

## Further Notes

- **Why Postgres is the only link between parts:** each part is a separate process,
  and in Go's case a separate language. A shared database with per-schema ownership,
  per-role permissions and versioned views gives the isolation of separate services
  without a message broker. If load ever needs it, `story_changes` can move to
  LISTEN/NOTIFY or a queue without changing the HTTP interface.
- **Why the server is read-only and thin:** all city logic (liveness, trust,
  scrubbing, lifetimes) lives in the pipeline and its views. The server can't drift
  from those rules, and a second client-facing server (another region, another app)
  would reuse them unchanged.
- **Original use case:** "pick a spot → latest information" is the "near a spot"
  query: one call returns stories around the point, newest first.
- **Open decisions:**
  - the hosting provider
  - Google Maps vs OSM tiles for public display
  - ~~the LLM provider~~ decided 2026-11-10: Claude through the Claude API (Console credit); model per task by measurement (`docs/specs/pipeline.md`, "LLM adapter")
  - the number of Facebook accounts (ingestion)
