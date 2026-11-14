# Vendored: omkarcloud/threads-scraper

- **Upstream:** https://github.com/omkarcloud/threads-scraper
- **Commit:** `190edf73f5c02482039b200a2facdba5e7dc00d3` (2026-11-04; the package code dates
  from 2026-09-21, later commits touch the README only).
- **License:** MIT, kept as `LICENSE`.
- **Why vendored and not installed:** upstream is not a package (no `setup.py` or
  `pyproject.toml`), and we patch it. Research and choice:
  `docs/research/threads-scrapers.md`, `docs/research/threads-integration.md`.
- **Runtime dependency:** `curl_cffi` only, pinned with hashes in `requirements-threads.lock`
  (from `requirements-threads.in`). Bumping it changes the TLS fingerprint threads.com sees
  (`IMPERSONATE = "chrome"` is the newest Chrome target of the installed version), so a bump is
  a reviewed change.
- **Hosts contacted:** `https://www.threads.com` only (`POST /graphql/query`, page GETs).
  Nothing here downloads media.

## Files

The sha256 of every file as fetched from upstream at the commit. `tests/ingest/test_threads_vendored.py`
checks that the verbatim files still match.

| File | Upstream path | Upstream sha256 | State |
|---|---|---|---|
| `LICENSE` | `LICENSE` | `7caaf660b4e720b0427dfbbc41263209de86687feb0fa9eb7bda7b32fde17611` | verbatim |
| `scraper_errors.py` | `scraper_errors.py` | `47b0040de79b3e51f73730f715029daddd4f4b3c7f368a6b532768467720ede5` | verbatim |
| `config.py` | `config.py` | `e14d4d0863826bb2c3f76a296d0450e4e35c885e7645192c2282535baeca5ef0` | **ours** (patch 2) |
| `threads/__init__.py` | `threads/__init__.py` | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` | verbatim (empty) |
| `threads/discovery.py` | `threads/discovery.py` | `59a508a94666eda32e6294822a1b1b10d9800552607041f9dca3d7ce3314ee12` | patched (5) |
| `threads/fetch.py` | `threads/fetch.py` | `43eaa6c4622eede1cf359ee0df365b949191306375140d82f9c26941fbb68990` | patched (1, 3, 4) |
| `threads/parsers.py` | `threads/parsers.py` | `2c08d6b05e89add91e0d9ae58ac19db83a5b8fc95f2bfb7e3ccf76d9bdb249b6` | verbatim |
| `threads/posts.py` | `threads/posts.py` | `574513375719ddca36a215bbf466c01988c5f174a2830d4236721b494b2ac4a2` | verbatim |
| `threads/queries.py` | `threads/queries.py` | `cd7fd73b702561ad60d9e14958bab99045c8fe7d63c51f39bd3c9a3317c9bf9d` | verbatim |
| `threads/refs.py` | `threads/refs.py` | `d141c47ad5f37bdc082ab191e4e7dca130785b68f8dac215225a2e496cf60fae` | verbatim |
| `threads/ssr.py` | `threads/ssr.py` | `38a915b4c5b89485447bdd49b185d546f86ada4ffcaa5272c887ee4f04abd453` | patched (2, 4) |
| `threads/users.py` | `threads/users.py` | `40f4e27344064c0fcacc364009c674f4f98397ff118a3ce2314e1983599e2ee6` | verbatim |
| `__init__.py` | — | — | ours (package docstring) |
| `VENDORED.md` | — | — | ours (this file) |

Left out:
- the HTTP server (`main.py`, `run.py`, `routes.py`, `schema_fields.py`);
- `threads/schemas.py` (the server's request validation; needs `marshmallow`);
- `threads/cache_config.py` (the server's cache TTLs);
- `threads/test_parsers.py` (its assertions on public-account fixtures are ported to
  `tests/ingest/test_threads_vendored.py`);
- the fixtures: those of public accounts are in `corpus/threads/upstream-190edf73f5/`, listed in
  `corpus/manifest.yaml`. Search, feed and related fixtures, and two post fixtures, hold
  private people's posts and are not copied.

## Patches

Every patch site carries an `observe patch N` comment (on the changed lines, or on the line
that opens a changed block). Nothing checks the patched files automatically: re-apply this list
by hand when re-vendoring.

1. **No `sys.path` insert** (`threads/fetch.py`). Upstream puts its repo root on `sys.path` and
   imports top-level `config` and `scraper_errors`. Here they are relative imports of this
   package's modules, because a top-level `config` would clash with anything else of that name.
2. **One attempt, no backoff, no proxy from the environment** (`config.py`, ours;
   `threads/ssr.py` `PAGE_ATTEMPTS`).
   - `MAX_RETRIES = 1` and `RETRY_BACKOFF = 0`, so `fetch._retrying` sends once and raises:
     a block (401/403/429, or HTML where JSON was expected) stops the run at the first request.
     Upstream retries a block twice more from the same address, after 2 s and 4 s.
   - `ssr.PAGE_ATTEMPTS = 1` (upstream 3): a page without its data is reported, not fetched again.
   - `threads_proxy()` and `threads_fallback_proxy()` return `None`. Upstream reads `THREADS_PROXY`
     from the environment.
3. **A request hook** (`threads/fetch.py`): `fetch.before_request(kind, url)` runs just before each
   send, with `kind` "graphql" or "page". It is a no-op by default; the scraper replaces it with a
   counter that raises once the run's budget is spent. A redirect curl follows within one call
   counts as one request.
4. **No swallowed errors** (`threads/fetch.py`, `threads/ssr.py`):
   - a failed `close()` of the session and a debug dump that can't be written are reported as
     `observe-warning: threads: …` on stderr (upstream: `except: pass`);
   - data-sjs blocks that aren't JSON are still skipped, and their count and first error are
     reported the same way (upstream: silent `continue`);
   - transport errors and JSON parse errors keep their cause (`raise … from e`), and the parse
     error is in the message;
   - `run_parallel` still raises the first failure, and reports every other one as a warning
     (upstream drops them).
5. **Tag search in one request** (`threads/discovery.py`): `search_tag(tag)` now skips the
   `/tag/<name>` page and its worker thread by default. The tag's thread counts are then `None`;
   we don't use them. `counts=True` behaves as upstream (two requests, in parallel threads, so a
   request hook must then be thread-safe).

Not changed, to note:
- the parsers' `to_int`/`iso_utc` and `discovery.parse_count` return `None` for values they can't
  read (marked `observe:` at `parse_count`): that is upstream's "unknown", not a lost error. A
  changed upstream type then shows up as nulls, which the scraper must check where it matters;
- `fetch.before_request` is one hook for the whole process, while sessions are per thread: the
  scraper installs it for its run, and it must be thread-safe if anything runs in parallel;
- `dump_debug` writes raw responses only when `THREADS_DEBUG_DIR` is set; never set it in
  production (dumps hold whole pages);
- `fetch.py`'s `__main__` smoke test sends a real request; nothing runs it.

## Re-vendoring

1. Fetch the new commit's files into an empty scratch directory. Read the diff against the commit
   above; don't run anything.
2. Copy the verbatim files, re-apply the patches, and update the table (hashes, commit). The test
   of verbatim hashes then passes again.
3. doc_ids going stale shows as `ThreadsExecutionError` naming the query. Upstream's
   `threads/queries.py` explains how to re-harvest them; a re-harvest is a patch to `queries.py`
   and is listed here.
