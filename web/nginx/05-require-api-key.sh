#!/bin/sh
# Without the API key nginx would forward every /v1 call keyless, and the site would show
# only "unavailable": refuse to start instead, saying why (docs/specs/web.md, "Serving").
if [ -z "${OBSERVE_WEB_API_KEY:-}" ]; then
    echo "web: OBSERVE_WEB_API_KEY is empty: set it in .env to the key whose hash is in OBSERVE_SERVER_API_KEYS (observe-server new-key)" >&2
    exit 1
fi
