"""Egress identities (docs/research/threads-integration.md B.4): for a platform read logged out,
the pool "account" stands for the address requests leave from, so every source reading it shares
one hourly budget and a block pauses all of them. Its credential file says which egress:

    {"egress": "direct"}      # this host's own address

Only "direct" exists so far; a proxy (an address and maybe a password) comes later (B.5). Both
the registration command and the Threads scraper check the file with ``load_egress``; neither
ever quotes its content.
"""

from __future__ import annotations

import json
from pathlib import Path


class EgressError(ValueError):
    """The egress credential file can't be used."""


def load_egress(path: Path) -> str:
    """The egress the file describes; only "direct" so far. Raises EgressError, never quoting
    the file's content."""
    try:
        value = json.loads(Path(path).read_text("utf-8"))
    except OSError as exc:
        raise EgressError(f"cannot read the egress file {path}: {exc.strerror}") from exc
    except UnicodeDecodeError as exc:
        raise EgressError(f"the egress file {path} is not text") from exc
    except json.JSONDecodeError as exc:
        # The decoder's message holds a position, never the document.
        raise EgressError(f"the egress file {path} is not valid JSON: {exc}") from exc
    if not isinstance(value, dict) or "egress" not in value:
        raise EgressError(f'{path} is not an egress description: expected {{"egress": "direct"}}')
    if value["egress"] != "direct":
        raise EgressError(f'{path}: egress must be "direct" (proxies are not supported yet)')
    return "direct"
