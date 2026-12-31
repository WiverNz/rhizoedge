#!/usr/bin/env python3
"""Wait for a human mark in a pinned Bench Wiring run, using stable item IDs."""
import argparse
import json
import os
import re
import sys
import time
from urllib.parse import urlencode
from urllib.request import urlopen

URL = os.environ.get("BENCH_WIRING_URL", "http://localhost:8765").rstrip("/")


def read(path, timeout=5):
    with urlopen(f"{URL}/api/{path}", timeout=timeout) as response:
        return json.load(response)


def matches(event, run, step, action, include_agent):
    if event["type"] != "run.mark" or event["entity"] != run:
        return False
    if event["actor"] not in (("person", "agent") if include_agent else ("person",)):
        return False
    mark = event["payload"]
    return (mark["completed"] is True
            and (step is None or step == mark["step"])
            and (action is None or action == mark["action"]))


def wait(args):
    record = read("runs/" + args.run)
    cursor = record["cursor"] if args.after is None else args.after
    deadline = time.monotonic() + args.timeout
    while time.monotonic() < deadline:
        seconds = min(25, max(0, deadline - time.monotonic()))
        params = urlencode(dict(entity=args.run, after=cursor, wait=seconds))
        page = read("events?" + params, seconds + 5)
        for event in page["items"]:
            if matches(event, args.run, args.step, args.action, args.include_agent):
                return {"status": "marked", "run": args.run, "cursor": event["cursor"],
                        "by": event["actor"], "at": event["at"], "mark": event["payload"]}
        cursor = page["cursor"]
    return {"status": "timeout", "run": args.run, "cursor": cursor}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run")
    parser.add_argument("--step")
    parser.add_argument("--action")
    parser.add_argument("--after", type=int, help="resume after a durable event cursor")
    parser.add_argument("--include-agent", action="store_true")
    parser.add_argument("--timeout", type=float, default=1800)
    args = parser.parse_args()
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", args.run):
        parser.error("invalid run ID")
    if args.action and not args.step:
        parser.error("--action requires --step")
    try:
        result = wait(args)
    except (OSError, ValueError, KeyError) as error:
        print(json.dumps({"status": "failed", "message": str(error)}))
        return 1
    print(json.dumps(result))
    return 0 if result["status"] == "marked" else 3


if __name__ == "__main__":
    sys.exit(main())
