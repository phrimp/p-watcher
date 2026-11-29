# Spec: Facebook anonymous mode (read logged out first, accounts as fallback)

Status: ready for implementation · 2026-11-25 · addendum to `docs/specs/ingestion.md`, from the
design session of 2026-11-25
Terms: see `GLOSSARY.md`. Changes:
- `docs/specs/ingestion.md`: account pool, job runner, `facebook_page` scraper, status
- `docs/specs/context-requests.md`: the `facebook` resolver's lease
Research: `docs/research/facebook-logged-out-scrapers.md`.
Build order: `docs/specs/implementation-plan.md`, "Facebook anonymous mode (addendum)".

## Problem Statement

Facebook pages are read with logged-in accounts. Accounts are scarce, die fast (one expired
after about a day in testing) and reading with them breaks Facebook's terms (ingestion spec,
"Platform risk"). Every run of every Facebook page spends account budget, and so would the
`facebook` resolver if it were switched on.

Since commit `e09b7de` (2026-11-20), our library, facebook-gql-scraper, has an anonymous mode:
`FacebookContext()` without a cookie file reads public pages logged out
(research, "XD-MHLOO/facebook-gql-scraper, anonymous mode"). What it can read logged out is
not known yet. A public page's HTML shows only its newest post, and whether the timeline can
be paged further back logged out is disputed (research, section 3). The mode is 5 days old
and has no reports from users.

## Solution

Every Facebook read tries anonymous mode first and falls back to an account only when Facebook
refuses the anonymous read. Accounts are spent only where anonymous mode can't do the job, and
the fetch runs measure how often that is.

- **Library pin:** `afe9492` → `aee8650` (upstream `main`, 2026-11-23). We have no patches to
  the library. Our own code around it (the parser for both post shapes, `debug=False`, the
  state file, the request counter, the exit mapping) stays.
- **The anonymous "account":** a new pool, `facebook_anon`, holding one account that stands for
  the egress identity, as Threads does: `/secrets/facebook_anon/<label>.json` with
  `{"egress": "direct"}`, registered with
  `observe-register-account --platform facebook_anon --label egress-default --hourly-budget 30`.
  Facebook limits logged-out readers by address, so every anonymous read shares one hourly
  budget and a block (exit 3) cools all of them. It is a separate pool from `threads`, although
  both leave from the same address: their limits are different platforms' limits.
- **Fallback in the job, not the scraper:** a scraper run stays single-mode. The job leases from
  the spec's pool, runs the scraper, and on exit 3 leases from the fallback pool and runs it
  again.

## Decisions

### Scraper (`facebook_page`)

- The leased credential file decides the mode. An egress file (`{"egress": ...}`) → anonymous:
  `FacebookContext()` with no cookie file. A cookie file → logged in, as today.
- Anonymous state (the library's doc ids) is kept in `anonymous-<egress label>.state.json` in
  the same state folder. The cookie-keyed name stays for accounts.
- Exit 3 in anonymous mode for every "Facebook won't serve this logged out" answer:
  - `LoginRequiredError` ("Unauthorized logged out query")
  - `RateLimitExceededError`, including code 1675004 ("Rate limit exceeded")
  - HTTP 429 and the other block or checkpoint responses already mapped to 3
  - a login wall or interstitial page served as HTTP 200 where JSON was expected
- Each of these also prints an `observe-warning:` line with the raw error text and code, so the
  trial can count them by kind. Code 1675004 may be a permanent refusal, not a rate limit
  (research, quoting tamnd/facebook-cli). It stays exit 3 until the trial shows which.
- A refusal partway through the timeline keeps the posts already read: they are written, the
  scraper exits 3, and the cursor isn't moved (it moves only after a read reaches stored posts
  or the timeline's end, as today). The account run then reads from the top; duplicates are
  dropped at ingest as usual, so no gap opens.
- The library retries an "empty node" response up to 10 times with no pause. We don't fork it:
  every request already goes through the request counter, which spaces requests and stops at
  the lease's budget. A run that spends its budget this way shows in its request count.
- Exit codes 0, 1, 2 and 4 keep their meaning in both modes.

### Job runner

- `ScraperSpec.fallback_pool` (new, optional). `facebook_page` gets
  `account_pool="facebook_anon"`, `fallback_pool="facebook_page"`.
- **Attempt 1:** lease from `account_pool`. If none is available (cooling, out of budget, or no
  account registered), go straight to attempt 2 and record why.
- **Attempt 2:** only after attempt 1 exits 3, or was skipped as above. Lease from
  `fallback_pool` and run the scraper again with the source's stored cursor.
- Exit 0, 1, 2 or 4 from attempt 1 never falls back: an account wouldn't fix a missing page or
  a local error, and a spent budget means wait.
- Each attempt reports its own lease as today (`rate_limited` cools the `facebook_anon`
  account, so later runs go straight to accounts until it is back).
- **Decided 2026-11-28 (by the build's coordinator, pending the user's confirmation): which
  refusals cool the egress.** Every exit 3 falls back, but what the `facebook_anon` pool hears
  depends on the refusal kind in the scraper's or resolver's warning line
  (`observe/ingest/refusals.py`):
  - address-level (`rate_limit`, `http_429`, `checkpoint`, `login_wall`, `blocked`,
    `request_refused`, and the timeline's `login_required`): `rate_limited`, the egress cools;
  - page-specific (`timeline_ended`, `empty`, `budget_spent`, and the resolver's per-post
    `post_login_required`): `ok`, the egress stays usable for the next page;
  - an exit 3 without a warning line, or with an unknown kind: address-level.

  Two further logged-out refusals came with this: `request_refused` (the "Your request
  couldn't be processed" error summary, which the library would otherwise retry until the
  budget is spent and record as a successful run), and a read that writes no post at all:
  `empty` (nothing served) or `budget_spent` (the budget ran out first); the resolver's
  `budget_spent` is a budget spent before any request was answered. `empty` and
  `budget_spent` are page-specific: an address-level block shows as one of the address kinds.
- Neither pool available: the run is `skipped_no_account` and the existing alert fires, as
  today.
- Attempt 1 exits 3 and no fallback account is available: the run ends with attempt 1's result
  (`partial` if it wrote items, else `failed`), the error naming both.
- One fetch run per job. Its outcome is the last attempt's; its item counts are the sum over
  attempts.

### Recording attempts

- New table `ingest.fetch_attempts`: `run_id`, `attempt` (1 or 2), `pool`, `account_id`
  (null when skipped), `skipped_reason`, `exit_code`, `requests_used`, `items_seen`, `error`.
  Every source job and context job writes one row per attempt, including jobs without a
  fallback pool (one row), so the history reads the same for every platform.
- `fetch_runs.requests_used` stays as the total.

### Status

- Per source: account requests over 24 hours split by pool.
- New line per platform with a fallback pool, over 24 hours: anonymous success rate (runs whose
  attempt 1 ended 0 or 4, out of runs with an attempt 1 that ran), fallbacks by refusal kind
  (from the warning lines), and runs that went straight to an account because `facebook_anon`
  was unavailable.

### `facebook` resolver

- The resolver catalog entry gets the same pair: `facebook_anon` first, `facebook_page` on
  exit 3, through the same attempt logic in the context job.
- Logged out, Facebook reportedly gives about 20 comments per post (research,
  tamnd/facebook-cli). A successful anonymous read is accepted as it is. A short comment list
  is not a refusal and doesn't fall back.
- It stays `enabled: false` until the timeline trial has run for 24 hours; the operator then
  turns it on.

## Testing Decisions

- Tests feed the scraper recorded library responses and check its JSON Lines, cursor and exit
  code. Each refusal kind has a recorded or reconstructed response; none needs the network.
- One live anonymous read before deploying: `Profile.get_posts()` for `tintucvtv24` from the
  development machine, about 5 to 10 requests, saved as the anonymous platform sample. It
  shows whether page 2 arrives logged out. Nothing runs on a schedule until deploy.
- The logged-in path is checked against the existing `facebook_page` and `facebook` resolver
  tests and recorded samples after the pin moves to `aee8650`.
- The job's fallback is tested through the Job seam with fake scrapers that exit with each
  code, and fake pools that are active, cooling or empty.

## Out of Scope

- Facebook groups, search and other platforms' anonymous modes.
- The other logged-out tools from the research (mohdtalal3/facebook_post_comment_scraper,
  tamnd/facebook-cli): tested later, separately.
- Proxies or more than one egress identity.
- Patching or forking facebook-gql-scraper.

## Open Questions

- `EmptyNodeError`, `DocIdStillInvalidError` and `SchemaChangedError` exit 1 logged out, as
  logged in, and never fall back. Logged out they may be how Facebook refuses an operation
  rather than a bug: the trial's exit-1 errors tell whether any of them should exit 3.
- Are the page-specific kinds really page-specific (decided 2026-11-28 above)? If
  `timeline_ended`, `empty` or `post_login_required` turn up on every page, they are the
  address's refusal and should cool the egress.
- Code 1675004: temporary (exit 3) or permanent for logged-out readers (exit 4)? Decided from
  the trial's warning counts.
- The `facebook_anon` budget: 30 requests an hour is a starting point, to be raised or lowered
  from the trial.
- If anonymous mode turns out to give only each page's newest post, every run will fall back
  to page further back. The trial shows whether anonymous mode saves enough account budget to
  keep.
