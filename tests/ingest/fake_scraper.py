"""Fake scraper program for the job-runner tests (ingestion spec, Testing Decisions, seam 2).

It speaks the scraper contract (``--ref``, repeated for a list reference, ``--output``,
``--cursor``, ``--credentials``, ``--options``)
and replays a scraper output file recorded from real data (built from the corpus by the
test) instead of talking to a source. Test-only knobs:

  --replay PATH       output file to copy into --output (line by line, flushed)
  --lines N           copy only the first N lines (a scraper that dies mid-run)
  --exit CODE         exit code after writing (default 0)
  --requests N        requests to report through $OBSERVE_REQUESTS_FILE
  --record PATH       write the contract arguments and environment facts as JSON
  --wait-for PATH     block until PATH exists (keeps the job running for lock tests)
  --sleep SECONDS     sleep after writing (timeout tests)
  --stderr LINE       print a line on stderr
  --runs PATH         append one JSON line per run: the contract arguments (for jobs that run
                      the scraper more than once, as a fallback does)
  --egress-OPTION     with an egress credential file (``{"egress": ...}``, a logged-out read),
                      this instead of --OPTION, for exit, lines, requests, replay and stderr:
                      the attempt on the egress pool and the fallback attempt on an account
                      behave differently
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--ref", required=True, action="append")
    p.add_argument("--options")
    p.add_argument("--output", required=True)
    p.add_argument("--cursor")
    p.add_argument("--credentials")
    p.add_argument("--replay")
    p.add_argument("--lines", type=int)
    p.add_argument("--exit", type=int, default=0)
    p.add_argument("--requests", type=int)
    p.add_argument("--record")
    p.add_argument("--wait-for")
    p.add_argument("--sleep", type=float, default=0.0)
    p.add_argument("--stderr", help="a line to print on stderr")
    p.add_argument("--runs")
    for name in ("exit", "lines", "requests"):
        p.add_argument(f"--egress-{name}", type=int)
    p.add_argument("--egress-replay")
    p.add_argument("--egress-stderr")
    args = p.parse_args()

    if args.credentials and _is_egress(args.credentials):
        for name in ("exit", "lines", "requests", "replay", "stderr"):
            value = getattr(args, f"egress_{name}")
            if value is not None:
                setattr(args, name, value)
    if args.runs:
        with open(args.runs, "a", encoding="utf-8") as runs:
            runs.write(json.dumps({"ref": args.ref[0] if len(args.ref) == 1 else args.ref,
                                   "cursor": args.cursor, "credentials": args.credentials,
                                   "request_budget": os.environ.get("OBSERVE_REQUEST_BUDGET")}) + "\n")

    if args.stderr:
        print(args.stderr, file=sys.stderr)

    if args.record:
        Path(args.record).write_text(json.dumps({
            "ref": args.ref[0] if len(args.ref) == 1 else args.ref,
            "cursor": args.cursor,
            "credentials": args.credentials,
            "database_env": sorted(k for k in os.environ if k.startswith("DATABASE_")),
            "request_budget": os.environ.get("OBSERVE_REQUEST_BUDGET"),
            **({"options": json.loads(args.options)} if args.options else {}),
        }))

    with open(args.output, "w", encoding="utf-8") as out:
        if args.replay:
            with open(args.replay, encoding="utf-8") as src:
                for number, line in enumerate(src, start=1):
                    if args.lines is not None and number > args.lines:
                        break
                    out.write(line)
                    out.flush()

    if args.requests is not None:
        Path(os.environ["OBSERVE_REQUESTS_FILE"]).write_text(f"{args.requests}\n")

    if args.wait_for:
        deadline = time.monotonic() + 30
        while not Path(args.wait_for).exists():
            if time.monotonic() > deadline:
                print("fake scraper: gave up waiting", file=sys.stderr)
                return 1
            time.sleep(0.02)
    if args.sleep:
        time.sleep(args.sleep)
    return args.exit


def _is_egress(path: str) -> bool:
    try:
        value = json.loads(Path(path).read_text("utf-8"))
    except (OSError, ValueError):
        return False
    return isinstance(value, dict) and "egress" in value


if __name__ == "__main__":
    sys.exit(main())
