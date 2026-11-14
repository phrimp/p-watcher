"""Our replacement for upstream's top-level ``config.py`` (VENDORED.md, patch 2).

The vendored code reads these at call time (``fetch._retrying``, ``fetch._session``).

- One attempt, no backoff: a blocked request (403/429, a login wall) raises at once instead
  of being sent twice more from the same address and spending the run's budget; a stale
  doc_id or a transport error is reported, not slept on. The job runner decides when to try
  again (the next scheduled run).
- No proxy from the environment: upstream honours ``THREADS_PROXY``, which would route
  traffic through whatever a stray variable names. A proxy, if ever needed, comes through a
  reviewed path (docs/research/threads-integration.md, B.5).

Upstream's ``PORT`` (its HTTP server) and the residential-fallback settings are not used.
"""

MAX_RETRIES = 1
RETRY_BACKOFF = 0  # seconds, multiplied by the attempt number; never reached with one attempt

# Read by fetch._escalate only when a fallback proxy exists; there is none.
THREADS_DIRECT_COOLDOWN = 900


def threads_proxy():
    return None


def threads_fallback_proxy():
    return None
