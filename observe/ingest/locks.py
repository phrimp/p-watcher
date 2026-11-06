"""The per-source file lock: at most one writer per source at a time (job runner, replay).

Lock files live in ``$OBSERVE_LOCK_DIR``, else ``<temp dir>/observe-jobs``. Cron and an
operator's shell must agree on that folder for the lock to mean anything: set
``OBSERVE_LOCK_DIR`` if their temp dirs differ.
"""

from __future__ import annotations

import contextlib
import fcntl
import os
import tempfile
from collections.abc import Iterator
from pathlib import Path


def default_lock_dir() -> Path:
    configured = os.environ.get("OBSERVE_LOCK_DIR", "").strip()
    return Path(configured) if configured else Path(tempfile.gettempdir()) / "observe-jobs"


@contextlib.contextmanager
def source_lock(lock_dir: Path, source_id: str) -> Iterator[bool]:
    """flock on the source's lock file; yields False when someone else holds it."""
    lock_dir.mkdir(parents=True, exist_ok=True)
    with (lock_dir / f"{source_id}.lock").open("a") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            yield False
            return
        try:
            yield True
        finally:
            fcntl.flock(handle, fcntl.LOCK_UN)
