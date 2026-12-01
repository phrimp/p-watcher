# Spec: Website (stage 4)

The website shows the city's live stories on a map and lists the citywide stories. It reads only the Go data-access server
(`docs/specs/server-go.md`). Slices are in `docs/specs/implementation-plan.md` (stage 4).

**Decided 2026-11-13:**
- OpenStreetMap tiles for now, Google Maps before any public launch (the plan's blocking
  decision for 4.1);
- Svelte with Vite;
- an nginx `web` container that serves the site and forwards `/v1`;
- Vietnamese and English, built for more languages;
- the production TLS proxy is nginx, later.

## Problem Statement

People in Ho Chi Minh City need to see what is happening around them, from the stories
the pipeline publishes, without an app install. The page must show places, areas and
road segments on a map, and read in the visitor's language. It must never let a post's text act as markup.

## Solution

A single-page site (Svelte 5, TypeScript, MapLibre) built to static files and served by
nginx. nginx also forwards `/v1` to the Go server and adds the API key there, so the key
never reaches browsers and the site needs no CORS. The site:
- draws the map's places as pins and clusters, areas as circles and segments as lines;
- opens a place's stories with their sources;
- lists the citywide stories, with category filters;
- reads in Vietnamese or English.

## User Stories

1. As a resident, I want to see the city's current stories as pins, so that I know where things are happening.
2. As a resident, I want a zoomed-out city to show counted clusters, so that the map stays readable.
3. As a resident, I want areas drawn as circles and road works as lines, so that I see what they cover.
4. As a resident, I want to tap a pin and read its stories with their sources, so that I can judge and follow them.
5. As a resident, I want a link that opens the map close up on a spot (`?at=lat,lng`), so that I can share or bookmark a part of the city.
6. As a resident, I want the citywide stories in a list, newest first, with more on request, so that I see what affects everyone.
7. As a resident, I want to filter by category, so that I see only what I care about.
8. As a resident, I want the interface in Vietnamese or English, remembered, so that I can read it. Stories stay as written.
9. As a resident, I want times relative ("5 phút trước") and in the city's time zone, so that I read them at a glance.
10. As an operator, I want the API key kept in nginx, so that it never ships to browsers.
11. As an operator, I want the server to count limits per visitor behind nginx, so that one heavy visitor doesn't use up everyone's allowance.
12. As the data owner, I want a post's text never treated as markup, so that a post can't run code in readers' browsers.
13. As a developer, I want browser tests against the real server on the real snapshot, so that what readers see is checked end to end.
14. As a developer, I want adding a language to be a file and a line, with gaps caught by the type checker and the tests, so that translations stay complete.

## Implementation Decisions

### Program and modules (`web/`)

- `src/lib/api.ts`: the `/v1` interface as the site calls it, typed. It uses the same
  origin; errors come back as `ApiError` with the server's stable code.
- `src/lib/i18n/`: languages, messages, the language in use, times (see Languages).
- `src/lib/MapView.svelte`: the map.
  - **Base:** MapLibre with OpenStreetMap raster tiles, credited.
  - **Fetching:** after each move (debounced 200 ms), it asks `/v1/map` for the view's
    box and zoom.
  - **Clusters and places:** clusters and places are DOM markers (buttons, named for
    screen readers and tests). A pin's colour is its newest story's category.
  - **Areas and segments:** areas are translucent circles (their radius), and segments
    are red lines in GL layers.
  - **Clicks:** a pin opens its popup (`PlacePopup`), and a segment its story
    (`StoryPopup`: at once from the map, then with sources from `/v1/stories/{id}`). A
    cluster zooms in. Any other tap does nothing but close an open popup: the map
    already shows every story in view. (A tap used to list the stories near that spot;
    dropped on 2026-11-14.)
  - **MapLibre's worker** is emitted as its own file (`?url`, `setWorkerUrl`). Bundled,
    MapLibre would look for it beside its own module, and no GL data would draw.
  - **Language changes:** markers and the map's credit follow the language at once.
  - **Filters:** a filter change asks again as soon as the map's layers exist, without
    waiting for the tiles.
  - **The view's state** shows as `data-status` (loading, ok, zoomIn, unavailable).
  - **The city overview** opens at zoom 11, where the server clusters.
- `src/lib/PlacePopup.svelte`: a place's name and stories. They show at once from the
  map's answer, then in full with sources from `/v1/places/{id}`.
- `src/lib/FeedPanel.svelte`: `/v1/feed`, newest first, "load more" while
  `next_cursor`.
- `src/lib/StoryCard.svelte`: one story:
  - category, state, summary, and when it was updated;
  - the sources count and official confirmation;
  - the links, each address once (the same article can come through two feeds),
    `http(s)` only, opening in a new tab with `noopener noreferrer`.
- `src/App.svelte`: the header, the language switch, the category chips, and the map
  beside the panel (stacked on narrow screens).
  - **The panel:** the city feed.
  - **Links:** `?at=lat,lng` opens the map at zoom 16 on that spot; nothing marks it.
  - **Group toggles** (news on at first, kept in local storage) and **category chips**
    for the groups that are on, labelled and coloured from `/v1/categories` (slice K.8;
    `docs/specs/categories.md`, "Website"). With everything shown, a chip shows only its
    category; after that, chips toggle, never down to none.

### Languages

- **Messages:** `vi.ts` is the reference; every other language is typed `Messages`, so
  a missing key fails the type check.
  - A message is text, or plural forms: any of CLDR's `zero`, `one`, `two`, `few`,
    `many`, with `other` always present.
    - `Intl.PluralRules` chooses the form by `count`.
    - A form a language doesn't spell out falls back to its `other`.
    - Languages with more plural forms (Russian's few/many) are covered by a unit test.
  - Placeholders are written `{name}`. A missing parameter stays visible.
- **Which language:**
  1. the link's (`?lang=`);
  2. else the saved choice (`localStorage`; a refused storage just isn't remembered);
  3. else the browser's first language we have;
  4. else Vietnamese.

  The language in use sets `<html lang>`.
- **Times:**
  - relative, numeric ("5 phút trước", "3 hours ago") with `Intl.RelativeTimeFormat`;
  - clock times in Asia/Ho_Chi_Minh, whatever the browser's zone.
- **Labels:** states and groups have labels in every language; categories take theirs
  from the server (Vietnamese, else English). Stories stay in Vietnamese.
- **Adding a language:**
  1. a file like `en.ts`;
  2. an entry in `messages` and in `localeTags`;
  3. a name in the switch.

### Text safety

- Every text from the server goes in as text (`{...}` in Svelte).
- Popups are Svelte components mounted into a node (`setDOMContent`).
- The test stack fails on `{@html`, `setHTML`, `innerHTML`, `outerHTML` or
  `insertAdjacentHTML` in `src/`.
- A link opens only for `http(s)` addresses.
- nginx sends a Content-Security-Policy: scripts from the site only, images from it and
  the tile server, connections to it.

### Serving (`web/nginx/default.conf.template`)

- **Paths:**
  - `/` is the site, with `index.html` for any page;
  - `/assets/` are kept a year (hashed names);
  - `/healthz` is the container's health check.
- **`/v1/`** goes to `OBSERVE_WEB_UPSTREAM` with `X-Api-Key: OBSERVE_WEB_API_KEY`,
  `X-Forwarded-For` and `X-Request-Id`. A key a client sends is replaced.
- **Addresses:**
  - The `edge` network has a fixed range (172.30.231.0/24), and the web container a
    fixed address in it (172.30.231.10).
  - The server trusts `X-Forwarded-For` from that address only
    (`OBSERVE_SERVER_TRUSTED_PROXIES`), so limits count per visitor.
  - Test stacks get their own `edge` range.
- **Without the key:** nginx refuses to start if `OBSERVE_WEB_API_KEY` is empty, saying
  why (`05-require-api-key.sh`). Otherwise every call would get 401 and the site would
  show only "unavailable".
- **Worker files:** nginx serves `.mjs` as JavaScript (its MIME table lacks it).
- **No source maps** are shipped.
- **The web key's allowance:** every visitor uses the one key nginx adds, so
  `OBSERVE_SERVER_RATE_PER_KEY` must fit all web traffic. The per-address limit is per
  visitor.
- **Dev:** the overlay publishes the site on `127.0.0.1:8088` (`OBSERVE_WEB_PORT`);
  `OBSERVE_WEB_ADDR=0.0.0.0` in `.env` publishes it on every address, the LAN included.

### Containers

- `web/Dockerfile`, with four stages:
  - **`dev`:** Node 22, `npm ci`, running as `node`;
  - **`build`:** `vite build`;
  - **`e2e`:** Playwright 1.65 with its browsers;
  - **`runtime`:** nginx-unprivileged 1.29 with the built site.

  All are pinned by digest.
- **The `web` service:**
  - on the `edge` network, read-only, with all capabilities dropped;
  - a tmpfs for nginx's generated config;
  - it waits for a healthy server.
- **Make targets:**
  - `make web-up` starts it;
  - `make test-web` runs the checks (also in `make test`);
  - `make web-lock` updates the lock file in a container.

## Testing Decisions

- **Main seam:** browser scenarios, on Playwright's Chromium, against the end-to-end
  stack in the test stack:
  1. `e2e-seed` makes a database, migrates it, makes the server's login role and loads
     the snapshot as at capture (`server/cmd/observe-testdata`);
  2. `e2e-server` is the Go server on it;
  3. `e2e-web` is the built site's nginx.

  Map tiles are answered blank, so no test reaches the internet.
- **Real data:** `corpus/snapshots/read-20261113`. The expected stories were read by hand
  and are the same as the server's tests.
- **Scenarios:**
  - a link to the Bến Thành metro station opens the map there with the station's pin,
    and the panel stays the city feed;
  - with the station's popup open, a tap 40 px beside the station (no pin, no line)
    only closes it (MapLibre's `closeOnClick`): the panel stays the feed, the address
    stays the same;
  - the station's pin opens its story with `https` sources that open in a new tab;
  - the city view shows clusters (at most the snapshot's 31 places);
  - halfway along the river bank, the area circles are drawn, and a click on the
    segment's line opens story 123 with its `https` sources;
  - the map's credit and the pins' labels follow the language;
  - the page loads with no console errors, and GL data is drawn. This would catch a CSP
    or worker failure: the first build's CSP blocked MapLibre's worker, unseen while
    only DOM markers were checked;
  - the feed lists the 44 citywide stories, 250 first, and the notice chip leaves 6;
  - English replaces the interface, sets `lang`, and stays after a reload; a `?lang=`
    link wins;
  - markup in a summary and a link title, and in a pin's name and story, shows as text,
    runs nothing, and a `javascript:` link isn't made. These come through substituted
    answers, the only ones not from the snapshot.
- **Unit tests (Vitest)** cover the languages:
  - same keys, placeholders and plural forms;
  - labels for every state and group;
  - interpolation and plurals;
  - the language choice order;
  - relative times and city clock times.
- **Also:** `svelte-check` with warnings as errors, and `npm audit` at moderate or above.
  Two low findings remain in a build-time dependency (deepmerge, through the Svelte Vite
  plugin), with no fix upstream; they don't reach the site.

## Out of Scope

- Google Maps (before any public launch: one module, `MapView`, to replace).
- The production TLS proxy (nginx, at the move to production).
- Syncing with "changes since" and freshness per story (slice 4.2).
- The mobile app (4.4).

## Further Notes

- **Built so far (slice 4.1):** all of the above.
- **Browser tests in the test stack:** 10 scenarios on the snapshot, plus the unit tests.
- **Not tested:** "load more" in the feed (the snapshot's 44 citywide stories fit one
  page of 50).
- **Live:** `make web-up` and http://127.0.0.1:8088. It needs `OBSERVE_WEB_API_KEY` in
  `.env`: the key whose hash is in `OBSERVE_SERVER_API_KEYS`.
