# Design v0.3: HCMC live map of what's happening

Status: **superseded** on 2026-11-06 by `docs/specs/system.md`, `docs/specs/ingestion.md`
and `docs/specs/pipeline.md`. Kept for the test results in §2 and the reasoning behind
later decisions.

## 1. Goal

Show every useful piece of current information about Ho Chi Minh City as soon as
it is published:
- **on a map** when it names a place
- **in a city feed** when it doesn't

The system follows chosen sources instead of searching. It keeps every post that
is about HCMC, and a post goes on the map only where it actually names a place.

### Not in v0.3
- No LLM call in code. The place-extraction step is done by hand, by an assistant
  reviewing posts, in the same format a model will use later.
- No public deployment. The map is served on localhost only (see §14).
- No TikTok or YouTube sources.
- No ML scoring model. Section 13 explains where it slots in later.

## 2. What earlier tests showed

| Test | Result | What it means for this design |
|---|---|---|
| v0.1: jam → search posts about the street | 0 relevant posts | ordinary jams don't produce posts |
| v0.2: Facebook keyword search | ~90 % ads; 0 events in 14 posts | **no search**; follow sources instead |
| 5 Facebook pages, 75 posts | ~1 in 4 posts names an HCMC place; 0 real-time incidents | the method works; **source choice decides speed** |
| 5 national RSS feeds, 71 items | ~1 in 18 about HCMC | prefer HCMC outlets and HCMC sections |
| Places geocoding, 10 places | 7 automatic; 3 right answers were among the candidates under another name | the model **picks the candidate** |
| Post-merger names | "Bạch Đằng" exists in both Q1 and Thủ Dầu Một | ward or district context is required |
| Facebook session | expired after ~1 day and ~50–60 requests | one account isn't dependable (§5.4) |

## 3. Overview

```
            sources.yaml (pages, groups, RSS, web pages; each with its own interval)
                                   │
   ┌──────────────── scheduler: poll each source when it's due ────────────────┐
   ▼                                                                            │
[1] Fetch ── per-kind adapter (rss / web / fb_page / fb_group)                  │
   ▼                                                                            │
[2] Normalize ── ids, dates → UTC, HTML unescape, strip tracking, dedupe        │
   ▼                                                                            │
[3] Rules ── ad patterns → category "ad"; place-list hints → needs_review flag  │
   ▼                                                                            │
[4] Place extraction (manual review now; model later)                           │
      → category + mentions[{place, role, district}]                           │
   ▼                                                                            │
[5] Geocode ── Places Text Search candidates → pick one → Place (by Places id) │
   ▼                                                                            │
[6] Stories ── group posts about the same thing                                 │
   ▼                                                                            │
[7] Hot areas ── weighted post rate per cell ── raises poll rate of sources ────┘
   ▼
[8] Export ── places.geojson (pins), segments, areas, feed.json → map page
```

## 4. Sources

### 4.1 Registry: `sources.yaml`

```yaml
- id: sgct1
  kind: fb_page            # rss | web | fb_page | fb_group
  ref: SGCT1               # username, group id, or URL
  name: Sài Gòn Của Tôi
  scope: hcmc              # hcmc | national (national posts need an HCMC place to be kept)
  tier: 2                  # sets the default polling interval
  interval_min: 30         # optional override
  enabled: true
- id: tuoitre_thoisu
  kind: rss
  ref: https://tuoitre.vn/rss/thoi-su.rss
  scope: national
  tier: 2
```

### 4.2 Tiers

| Tier | Typical source | Default interval | Hot-area interval |
|---|---|---|---|
| 1, minutes | VOV Giao thông, community/traffic groups, outlets' Facebook pages | 10 min | 5 min |
| 2, under an hour | HCMC sections of news RSS, HCMC pages | 20 min | 10 min |
| 3, hours | official notices (city, hydro-meteorology, EVNHCMC/SAWACO schedules) | 60 min | 60 min |

### 4.3 Adapters

All adapters share one interface: `fetch(source, since) -> list[RawPost]`. Each one is
tested against a saved sample of that source, because every feed tested so far had a
quirk:
- Tuổi Trẻ uses US-style local dates with a narrow no-break space.
- SGGP's dates have no timezone (read as Vietnam time).
- Thanh Niên's titles are HTML-encoded.
- NLĐ intermittently returns an empty body. That's logged as a source warning,
  not treated as zero news.
- VOV Giao thông has no RSS at `/rss`. It needs a `web` adapter (Scrapling) or its
  Facebook page.

Adapter details:
- **`fb_page`:** read through the page timeline with facebook-gql-scraper.
- **`fb_group`:** read through the group feed. The account must be able to see the
  group.
- **Facebook in general:** each read is one request per result page, with text
  included. Never call the library's `SearchEngine` (dropped in v0.3).
- **`web`:** Scrapling, with a CSS-selector config per site.

### 4.4 Facebook account handling

- **Accounts:** an account pool in `secrets/fb_accounts/*.json` (cookie files), used
  in turn. Run with 2–3 accounts.
- **Budget:** a request limit per account per hour, 30 to start. Requests are spaced
  with jitter.
- **Session health:**
  - `SessionExpired` marks the account `dead`, takes it out of the pool and alerts
    once. There are no retries on a dead session.
  - Any other error counts as a strike; 3 strikes in a row cool the account down
    for 1 hour.
- **Status:** `observe status` shows each account's state, requests in the last
  hour, and when it was last OK.
- **Fallback:** a source that is also available as RSS or web uses that first.
  Facebook is only for sources that publish nowhere else.

### 4.5 Comments (fallback for location only)

- **When:** only for posts whose review says `needs_location` (§6) and whose
  `comments_count ≥ 3`.
- **How much:** first page only, at most 20 comments, one fetch per post. There's
  no re-polling in v0.3.
- **Filtering:** keep comments containing place or traffic words, and drop
  tag-only comments and those under 15 characters.
- **Use:** comments can only add a `site` mention, either when ≥ 2 comments agree
  on the place or when review picks one with the post as context. A comment never
  creates a story on its own.
- **Privacy:** store only the comment text and time. Never store or show commenter
  names or profile links.

## 5. Normalize and store

### 5.1 Post

| Field | Notes |
|---|---|
| `id` | `fb:<post id>`, `rss:<sha1(canonical url)>`, `web:<sha1(url)>` |
| `source_id` | from sources.yaml |
| `url` | canonical, with tracking parameters (`utm_*`, `fbclid`) removed |
| `title`, `text` | HTML-unescaped, whitespace-normalized |
| `published_at` | UTC; if missing, `fetched_at` with `time_estimated = true` |
| `fetched_at` | |
| `author_label` | page or outlet name only; never a private person's name |
| `comments_count`, `reactions` | engagement, when the source provides it |
| `status` | `new → reviewed → placed / feed / hidden` |

### 5.2 Storage

SQLite (Python standard library), because posts ↔ places is many-to-many:
- `data/observe.db` holds the tables `posts`, `places`, `mentions`, `stories`,
  `story_posts`, `fetch_log` and `accounts`.
- Retention: post text is kept for 30 days; aggregates (places, story counts) are
  kept longer.

## 6. Rules (before review)

1. **Ad patterns** set `category = ad` (hidden by default, never deleted):
   - phone numbers, `LH`/`liên hệ`, `giá \d`, `tr/tháng`, `cho thuê`, `bán`,
     `chính chủ`, `sổ hồng`
   - two or more matches → ad
2. **Scope:** a national source's post with no HCMC hint (a place-list match,
   "TP.HCM", "Sài Gòn") is marked `out_of_scope` and skips review.
3. **Place list (optional in v0.3):** HCMC street, landmark, ward and bridge names
   from the Geofabrik Vietnam OSM extract (724 MB, a one-off download; Overpass
   was overloaded in tests).
   - It only *flags* likely places, to help review. It never geocodes by itself.
   - Without it, everything in scope goes to review.

## 7. Place extraction (review step; the model's job later)

**Input:** post title + text, source, time, plus filtered comments when
`needs_location`.

**Output:** one JSON line per post in `data/reviews.jsonl`:

```json
{"post_id": "fb:123",
 "category": "traffic",
 "summary": "Kẹt xe từ cầu Sài Gòn đến ngã tư Hàng Xanh do va chạm",
 "mentions": [
   {"place": "cầu Sài Gòn", "role": "segment_start", "district": "Thủ Đức"},
   {"place": "ngã tư Hàng Xanh", "role": "segment_end", "district": "Bình Thạnh"},
   {"place": "Nguyễn Hữu Cảnh", "role": "site", "district": "Bình Thạnh"}
 ],
 "needs_location": false,
 "expires_hint": null}
```

- **Categories:** `incident` (flood, accident, fire, collapse, fallen tree),
  `traffic`, `utilities` (power, water), `notice` (closures, rules, schedules),
  `weather`, `infrastructure`, `community`, `ad`, `other`
- **Roles:**

  | Role | Meaning | Map |
  |---|---|---|
  | `site` | where it happens | pin |
  | `segment_start` / `segment_end` | a stretch of road | line |
  | `area` | a ward or district as a whole ("mất điện phường X") | area marker |
  | `reference` | helps locate a site ("gần chợ Bà Chiểu") | none |
  | `person` | where someone lives or comes from | none |

- **No mention with `site`, `segment` or `area`:** the post goes to the city feed
  (if useful) or is hidden.
- **`expires_hint`:** an ISO time when the post states an end ("cấm đường đến
  22h"). It overrides the category lifetime.

### 7.1 Picking the geocoding candidate

Geocoding (§8) returns up to 5 candidates per mention. If none matches by name
automatically, the reviewer (or model) gets the candidates and answers with the
index or `none`. Example: "nút giao An Phú" → candidate 1, "Nút giao thông An Phú".

## 8. Geocoding

- **API:** Places API (New) Text Search with the service account, restricted to the
  HCMC bounding box (post-merger, excluding Côn Đảo).
- **Field mask:** `places.id,places.displayName,places.formattedAddress,places.location,places.types`
- **Query:** `"{place}, {district}, Thành phố Hồ Chí Minh"`. The district is
  required whenever the post gives one, because merged-city names repeat
  (Bạch Đằng: Q1 / Thủ Dầu Một).
- **Automatic acceptance:** the address contains the place core first, then the
  display name, matching whole words with house numbers, `Đ.` and intersection
  words removed (the v0.2 rules).
  - Otherwise the candidates go to review (§7.1).
  - Out-of-city places never match and stay unlocated.
- **Place identity:** the Places `id`. Every spelling of the same place lands on
  one `places` row.
- **Areas (wards, districts):** stored as a Place with `kind = area`, shown as a
  circle (ward ≈ 800 m, district ≈ 3 km). OSM boundaries can replace this later.
- **Segments:** stored as two Places. v0.3 draws a straight line; routing along
  the road comes later.
- **Cache:** by query text. Hits are kept; misses expire after 1 day.

## 9. Data model

```
posts ──< mentions >── places
  │        (role, excerpt, weight)
  └──< story_posts >── stories
```

- **mentions:** `post_id, place_id, role, excerpt, weight`, where
  `weight = 1 / (number of site + segment + area mentions in the post)`
- **places:** `id (Places id or area:<name>), kind (point | area), name, address, lat, lng`
- **stories:** `id, category, summary, first_seen, last_seen, expires_at, post_count, source_count`

## 10. Stories

A story is several posts about the same thing.

**A post joins an existing story when all of these hold:**
- the same category, or both are `incident` or `traffic`
- they share at least one place (`site`/`segment`/`area`), or points are within 300 m
- `published_at` is within 24 h of the story's `last_seen` (6 h for `incident` / `traffic`)
- titles or summaries are similar: character-trigram cosine ≥ 0.35, standard library only

**Otherwise** it starts a new story.

**Story ids** are stable: the hash of the first post's id.

**Story summary:** the latest reviewed summary. **Source count:** distinct sources,
which shows how many sources confirm it.

**Lifetime after `last_seen`** (unless `expires_hint` says otherwise):

| Category | Lifetime |
|---|---|
| incident | 3 h |
| traffic | 90 min |
| utilities | until the stated end, else 12 h |
| notice | until the stated end, else 3 days |
| weather | 6 h |
| infrastructure | 3 days |
| community | 24 h |
| other | 24 h |

## 11. Hot areas

- **Grid:** 0.02° cells (~2.2 km).
- **Heat:** `Σ mention.weight` over `site`/`segment`/`area` mentions of posts in the
  last 2 h, so one post adds at most 1 in total.
- **Hot:** heat ≥ 3, or heat ≥ 2 from ≥ 2 sources. At most 3 hot areas at once.
  A cell is "cooling" for one cycle after it drops below the threshold.
- **Effect:**
  - Every tier-1/2 source linked to the area polls at its hot interval (§4.2). A
    source is linked when it produced posts in that cell in the last 7 days.
  - A Google News search for the area's top 2 place names runs every 10 min while
    the area is hot. It needs no login.

## 12. Output and map

**Files written by `observe build`, all served from `map/`:**
- `places.geojson`: one Point per place that has live stories. Properties:
  - `place_id, name, address`
  - `stories[]`: newest first, each with `category, summary, last_seen,
    expires_at, post_count, sources[]` and `posts[]` (`source, url, time, title`)
  - `also_mentions[]`: other places named by the same posts
- `segments.geojson`: LineStrings for segment mentions, with the story link.
- `areas.geojson`: area circles and hot-area cells.
- `feed.json`: city-feed stories (no site), newest first.

**Map page:**
- **Pins** are coloured by the newest story's category and sized by the number of
  live stories.
- **Popup:** the place's stories, each opening to its posts. Includes "Cũng được
  nhắc: …" links that pan to the other places.
- **Side panel:** the city feed.
- **Filters:** category toggles; `ad` and `other` are off by default.
- **Live behaviour:** ages and expiry are computed in the browser from absolute
  times. The page reloads the data every 60 s.
- **Untrusted text:** all post text goes in with `textContent`.

## 13. Later: ML scoring and LLM

**Where an LLM fits:** a model replaces the manual review in §7 with the same JSON
output. Estimated cost with Claude Haiku 5.5: posts from about 30 sources at
~300–500 tokens each comes to cents per day.

**Where ML scoring fits:** if volume grows (many groups, comments), a TF-IDF +
logistic regression scorer goes between §6 and §7. It's trained on `reviews.jsonl`,
so every manual review now is also training data.

## 14. Privacy and terms

- **Personal data:** posts may contain personal data, which is covered by
  Vietnam's PDPL and Decree 13:
  - store author labels only for pages and outlets, never private names
  - never store commenter names
  - keep text for 30 days
  - serve on localhost only
- **Google terms:** they require Places results to be shown on a Google map. v0.3
  (internal) uses Leaflet with OSM tiles. A version shown to users must switch to
  the Google Maps JavaScript API, which needs a browser API key. This needs a
  decision before any external demo.
- **Platform terms:** reading Facebook with a logged-in account breaks Facebook's
  terms, and accounts can be lost at any time (§4.4). Prefer RSS and websites.

## 15. Commands

| Command | Does |
|---|---|
| `observe run` | scheduler loop: polls due sources, stores posts, applies rules (§6) |
| `observe review` | prints posts waiting for review (and candidates for §7.1) |
| `observe build` | reads reviews → geocodes → mentions → stories → hot areas → map files |
| `observe serve` | serves the map on 127.0.0.1 |
| `observe status` | sources (last fetch, errors), Facebook accounts, queue sizes |

## 16. Tests (seams to agree before coding)

| Proposed seam | Catches | Misses |
|---|---|---|
| Adapters on saved samples | date, encoding and empty-feed quirks per source | live format changes |
| Rules (ads, scope) | ad patterns and false positives on real samples | new ad styles |
| Review parsing (`reviews.jsonl`) | schema errors, roles, candidate picks | review quality |
| Mentions → places → stories (fake geocoder) | many-to-many, weights, story grouping, lifetimes | real Places behaviour |
| Hot areas | weights 1/n, thresholds, cooling, poll-rate changes | real traffic patterns |
| Export | GeoJSON shapes, also_mentions, feed | rendering |

## 17. How we judge v0.3

Run for 2–3 days, then measure:

| Metric | Target |
|---|---|
| Share of in-scope posts with ≥ 1 placed mention | report the figure (baseline ~25 % on HCMC pages) |
| Geocoding: auto-accepted correct / picked from candidates / wrong | wrong < 5 % |
| Time from publication to the map (fetch interval + review) | tier 1 ≤ 15 min, excluding manual review delay |
| Incidents found per day, and which sources found them first | this decides the source list |
| Facebook requests per account-hour; session lifetime | stay within budget; no dead accounts |

## 18. Decisions needed

1. **Incident sources:** VOV Giao thông and HCMC groups. Which groups, and can the
   account(s) join them?
2. **Facebook accounts:** how many (2–3 suggested), and re-exported cookies for the
   expired one.
3. **Comments:** include them in v0.3 (§4.5), or wait until incident sources work?
4. **Place list:** download the 724 MB OSM extract now, or defer (§6.3)?
5. **Map tiles:** OSM for internal use now, and Google Maps JS before showing
   anyone outside?

## 19. Build order

1. SQLite store, Post/Place/Mention/Story models, migration of v0.2 data
2. `sources.yaml` and adapters (RSS first, then fb_page, fb_group, web), with sample tests
3. Rules (ads, scope)
4. `review` / `reviews.jsonl` parsing, and candidate picking
5. Geocoding with Places ids and areas
6. Stories and lifetimes
7. Hot areas and poll-rate feedback
8. Export and map page (pins with stories, segments, areas, feed, filters)
9. Facebook account pool and `status`
10. Comments fallback (if decision 3 says yes)
