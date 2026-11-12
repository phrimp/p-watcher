"""Fake resolver program for the context job tests (docs/specs/context-requests.md): speaks
resolve mode (``--resolve INPUT --output PATH [--credentials PATH]``) and answers each
request from a script instead of fetching. Test-only knobs:

  --script PATH   JSON: {item external_id: {"items": [...], "targets": [{"result", "reason"}]}};
                  an entry with "no_answer": true writes its items but no answer line;
                  requests for items not in the script get no line at all
  --exit CODE     exit code after writing (default 0)
  --requests N    requests to report through $OBSERVE_REQUESTS_FILE
  --record PATH   write the input requests and environment facts as JSON
  --replay PATH   instead of the script: a recorded resolve-mode output (one request's),
                  its lines given to the first input request
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--resolve", required=True)
    p.add_argument("--output", required=True)
    p.add_argument("--credentials")
    p.add_argument("--script")
    p.add_argument("--replay")
    p.add_argument("--exit", type=int, default=0)
    p.add_argument("--requests", type=int)
    p.add_argument("--record")
    args = p.parse_args()
    requests = [json.loads(line) for line in Path(args.resolve).read_text(encoding="utf-8").splitlines() if line]
    script = json.loads(Path(args.script).read_text(encoding="utf-8")) if args.script else {}
    if args.record:
        Path(args.record).write_text(json.dumps({
            "requests": requests,
            "credentials": args.credentials,
            "database_env": sorted(k for k in os.environ if k.startswith("DATABASE_")),
        }))
    with open(args.output, "w", encoding="utf-8") as out:
        if args.replay:
            first = requests[0]["request"]
            for line in Path(args.replay).read_text(encoding="utf-8").splitlines():
                entry = json.loads(line)
                key = "request" if "item" in entry else "defer" if "defer" in entry else "answer"
                entry[key] = first
                out.write(json.dumps(entry, ensure_ascii=False) + "\n")
        for request in ([] if args.replay else requests):
            plan = script.get(request["external_id"])
            if plan is None:
                continue
            for item in plan.get("items", []):
                out.write(json.dumps({"item": item, "request": request["request"]}, ensure_ascii=False) + "\n")
            if not plan.get("no_answer"):
                targets = [{"target": t["target"], **r} for t, r in zip(request["targets"], plan["targets"])]
                out.write(json.dumps({"answer": request["request"], "targets": targets}, ensure_ascii=False) + "\n")
    if args.requests is not None and os.environ.get("OBSERVE_REQUESTS_FILE"):
        Path(os.environ["OBSERVE_REQUESTS_FILE"]).write_text(str(args.requests))
    return args.exit


if __name__ == "__main__":
    sys.exit(main())
