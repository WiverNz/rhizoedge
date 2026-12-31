#!/usr/bin/env python3
"""Keep a JSON file in docs/wiring and its Bench Wiring document in step.

The file is a tracked copy of a library document, found by its short name
(the file name without .json unless --slug says otherwise). Bench Wiring stays
the only writer of its library: push sends the file as a new revision through
the API, pull writes the current revision into the file, check compares both.

A push needs the revision this copy last matched (kept in local/wiring-sync/).
When someone saved the document in Bench Wiring since then, push stops instead
of overwriting it. No command assigns the recorded state of a bench.

Exit codes: 0 done, 1 error, 3 conflict, 4 check found differences.
"""
import argparse
import hashlib
import json
import os
import sys
import time
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

# Bench Wiring listens on 127.0.0.1 only. On Windows "localhost" tries IPv6 first
# and waits about two seconds per request, so connect to the address itself.
URL = os.environ.get("BENCH_WIRING_URL", "http://127.0.0.1:8765").rstrip("/").replace(
    "//localhost:", "//127.0.0.1:")
ROOT = Path(__file__).resolve().parents[2]
STATE = Path(os.environ.get("WIRING_SYNC_STATE") or ROOT / "local" / "wiring-sync")
CONFLICT, DIFFERENT = 3, 4


class Failure(Exception):
    def __init__(self, message, code=1):
        super().__init__(message)
        self.code = code


def call(method, path, body=None, headers=None):
    data = None if body is None else json.dumps(body, ensure_ascii=False).encode()
    request = Request(f"{URL}/api/{path}", data=data, method=method,
                      headers={"Content-Type": "application/json", **(headers or {})})
    try:
        with urlopen(request, timeout=30) as response:
            return json.load(response)
    except HTTPError as error:
        try:
            message = json.load(error)["error"]["message"]
        except (ValueError, KeyError, TypeError):
            message = error.reason
        raise Failure(f"Bench Wiring answered {error.code} to {method} {path}: {message}",
                      CONFLICT if error.code == 412 else 1) from None
    except URLError as error:
        raise Failure(f"Bench Wiring is not reachable at {URL}: {error.reason}") from None


def encode(content):
    """The one byte form of a copy, so that Git shows only real changes."""
    return (json.dumps(content, ensure_ascii=False, indent=2) + "\n").encode()


def read_file(path):
    try:
        content = json.loads(path.read_bytes())
    except FileNotFoundError:
        raise Failure(f"{path} does not exist") from None
    except ValueError as error:
        raise Failure(f"{path} is not valid JSON: {error}") from None
    if not isinstance(content, dict) or content.get("version") != 2:
        raise Failure(f"{path} is not Bench Wiring v2 content")
    return content


def slug_of(args, path):
    return args.slug or path.stem


def find(slug):
    found = [d for d in call("GET", "documents") if d.get("slug") == slug]
    return found[0] if found else None


def marker(slug):
    try:
        return json.loads((STATE / f"{slug}.json").read_text(encoding="utf-8"))
    except FileNotFoundError:
        return None


def remember(slug, document, revision):
    STATE.mkdir(parents=True, exist_ok=True)
    (STATE / f"{slug}.json").write_bytes(
        encode({"document": document, "revision": revision}))


def head(document):
    return call("GET", f"revisions/{document['head']}")["content"]


def diagnose(content):
    report = call("POST", "diagnostics", {"diagram": content})
    lines = {}
    for s in report["electrical"]["steps"]:
        for f in s["findings"]:
            if f["severity"] in ("note", "unknown"):
                continue
            text = f["message"] if isinstance(f["message"], str) else f["message"].get("en")
            lines.setdefault(f"  {f['severity']}: {f['code']}: {text}", None)
    for w in report["layout"]["warnings"]:
        lines.setdefault(f"  layout: {w['code']}: {w.get('id', '')} {w.get('message', '')}".rstrip(), None)
    for line in lines:
        print(line)


def push(args, path):
    content = read_file(path)
    slug = slug_of(args, path)
    diagnose(content)
    document = find(slug)
    if document is None:
        if not args.create:
            raise Failure(f"No document named {slug}. Give --create with --bench or --unbound")
        bench = None
        if not args.unbound:
            benches = [b for b in call("GET", "benches") if b.get("slug") == args.bench]
            if not benches:
                raise Failure(f"No bench named {args.bench}")
            bench = benches[0]["id"]
        key = "sync-create-" + hashlib.sha256(slug.encode() + encode(content)).hexdigest()[:40]
        made = call("POST", "documents", {"content": content, "bench": bench, "slug": slug,
                                          "status": args.status}, {"Idempotency-Key": key})
        remember(slug, made["id"], made["head"])
        print(f"{slug}: created {made['id']} revision {made['head']}")
        return 0
    if head(document) == content:
        remember(slug, document["id"], document["head"])
        print(f"{slug}: unchanged, revision {document['head']}")
        return 0
    known = marker(slug)
    if not known or known["revision"] != document["head"]:
        raise Failure(f"{slug}: the document was saved in Bench Wiring after this copy "
                      f"(revision {document['head']}). Compare, then pull or merge by hand", CONFLICT)
    key = "sync-" + hashlib.sha256(document["head"].encode() + encode(content)).hexdigest()[:40]
    saved = call("PUT", f"documents/{document['id']}", {"content": content},
                 {"If-Match": f'"{document["version"]}"', "Idempotency-Key": key})
    remember(slug, saved["id"], saved["head"])
    print(f"{slug}: saved revision {saved['head']}")
    return 0


def pull(args, path):
    slug = slug_of(args, path)
    document = find(slug)
    if document is None:
        raise Failure(f"No document named {slug}")
    content = head(document)
    if path.exists() and path.read_bytes() != encode(content) and not args.overwrite:
        known = marker(slug)
        mine = read_file(path)
        base = call("GET", f"revisions/{known['revision']}")["content"] if known else None
        if mine != content and mine != base:
            raise Failure(f"{path} has changes that are not in Bench Wiring. Push them first "
                          "or give --overwrite to drop them", CONFLICT)
    path.write_bytes(encode(content))
    remember(slug, document["id"], document["head"])
    print(f"{slug}: wrote revision {document['head']} to {path}")
    return 0


def check(args, paths):
    different = []
    for path in paths:
        slug = slug_of(args, path)
        document = find(slug)
        if document is None:
            different.append(f"{path}: no document named {slug}")
            continue
        content = head(document)
        if not path.exists() or path.read_bytes() != encode(content):
            same = path.exists() and read_file(path) == content
            different.append(f"{path}: {'same content, other formatting' if same else 'differs from'} "
                             f"revision {document['head']}")
            continue
        remember(slug, document["id"], document["head"])
        print(f"{path}: matches revision {document['head']}")
    for line in different:
        print(line)
    return DIFFERENT if different else 0


def watch(args, path, settle=2.0, poll=0.5):
    print(f"Watching {path}. Ctrl+C stops.")
    seen = path.stat().st_mtime_ns if path.exists() else None
    changed = None
    while True:
        time.sleep(poll)
        now = path.stat().st_mtime_ns if path.exists() else None
        if now != seen:
            seen, changed = now, time.monotonic()
        if changed is not None and time.monotonic() - changed >= settle:
            changed = None
            try:
                push(args, path)
            except Failure as error:
                print(error, file=sys.stderr)


def main(argv=None):
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(errors="replace")
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("command", choices=["push", "pull", "check"])
    parser.add_argument("files", nargs="+", type=Path)
    parser.add_argument("--slug", help="short name of the document, default the file name")
    parser.add_argument("--watch", action="store_true", help="push: send each save after a pause")
    parser.add_argument("--create", action="store_true", help="push: create a missing document")
    parser.add_argument("--bench", default="3k5v", help="push --create: short name of its bench")
    parser.add_argument("--unbound", action="store_true", help="push --create: bind it to no bench")
    parser.add_argument("--overwrite", action="store_true",
                        help="pull: replace a file even when it has changes not in Bench Wiring")
    parser.add_argument("--status", choices=["draft", "published"], default="draft")
    args = parser.parse_args(argv)
    if args.slug and len(args.files) > 1:
        parser.error("--slug needs exactly one file")
    if args.watch and (args.command != "push" or len(args.files) > 1):
        parser.error("--watch works with push and one file")
    try:
        if args.command == "check":
            return check(args, args.files)
        if args.watch:
            return watch(args, args.files[0])
        for path in args.files:
            (push if args.command == "push" else pull)(args, path)
        return 0
    except Failure as error:
        print(error, file=sys.stderr)
        return error.code
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main())
