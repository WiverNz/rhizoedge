#!/usr/bin/env python3
"""Keep the JSON copies in docs/wiring and their Bench Wiring documents in step.

Which file belongs to which document is recorded in the tracked index
docs/wiring/links/documents.json: the path of each copy, the document ID, its
bench and the revision the copy last matched, all within one Bench Wiring
installation. File names and short names identify nothing.

Bench Wiring stays the only writer of its library: push sends a copy as a new
revision through the API, pull writes the current revision into the copy,
check compares them. A push needs the revision in the index to be the current
one: when the document was saved in Bench Wiring since, it stops instead of
overwriting. No command assigns the recorded state of a bench.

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
COPIES = Path(os.environ.get("WIRING_COPIES") or ROOT / "docs" / "wiring")
INDEX = COPIES / "links" / "documents.json"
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
    """The one byte form of a copy and of the index, so Git shows only real changes."""
    return (json.dumps(content, ensure_ascii=False, indent=2) + "\n").encode()


def read_copy(path):
    try:
        content = json.loads(path.read_bytes())
    except FileNotFoundError:
        raise Failure(f"{path} does not exist") from None
    except ValueError as error:
        raise Failure(f"{path} is not valid JSON: {error}") from None
    if not isinstance(content, dict) or content.get("version") != 2:
        raise Failure(f"{path} is not Bench Wiring v2 content")
    return content


class Index:
    """The tracked record of which copy is which document."""

    def __init__(self):
        try:
            data = json.loads(INDEX.read_bytes())
        except FileNotFoundError:
            data = {"installation": None, "documents": {}}
        self.installation = data["installation"]
        self.entries = data["documents"]
        seen = {}
        for key, entry in self.entries.items():
            if entry["document"] in seen:
                raise Failure(f"{INDEX}: {key} and {seen[entry['document']]} name the same document")
            seen[entry["document"]] = key

    def key(self, path):
        try:
            return Path(path).resolve().relative_to(COPIES.resolve()).as_posix()
        except ValueError:
            raise Failure(f"{path} is not under {COPIES}") from None

    def entry(self, path):
        return self.entries.get(self.key(path))

    def owner(self, document):
        return next((k for k, e in self.entries.items() if e["document"] == document), None)

    def library(self):
        """Refuse to touch documents of another Bench Wiring installation."""
        installation = call("GET", "info")["installation"]
        if self.installation not in (None, installation):
            raise Failure(f"{INDEX} belongs to Bench Wiring installation {self.installation}, "
                          f"this one is {installation}. Track the copies again for it")
        self.installation = installation

    def record(self, path, document, revision):
        key = self.key(path)
        other = self.owner(document["id"])
        if other not in (None, key):
            raise Failure(f"Document {document['id']} is already tracked as {other}")
        self.entries[key] = {"document": document["id"], "bench": document.get("bench"),
                             "slug": document.get("slug"), "revision": revision}

    def save(self):
        INDEX.parent.mkdir(parents=True, exist_ok=True)
        data = {"installation": self.installation,
                "documents": dict(sorted(self.entries.items()))}
        if not INDEX.exists() or INDEX.read_bytes() != encode(data):
            INDEX.write_bytes(encode(data))


def document_of(index, path):
    entry = index.entry(path)
    if entry is None:
        raise Failure(f"{index.key(path)} is not tracked in {INDEX}. "
                      "Use push --create for a new document or pull --document ID for an existing one")
    document = call("GET", f"documents/{entry['document']}")
    if document.get("bench") != entry.get("bench"):
        raise Failure(f"{index.key(path)}: the document is now on bench {document.get('bench')}, "
                      f"the index says {entry.get('bench')}. Review before syncing")
    return entry, document


def revision(rid):
    return call("GET", f"revisions/{rid}")["content"]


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


def create(args, index, path, content):
    bench = None
    if not args.unbound:
        found = [b for b in call("GET", "benches") if b.get("slug") == args.bench]
        if not found:
            raise Failure(f"No bench with short name {args.bench}")
        bench = found[0]["id"]
    body = {"content": content, "bench": bench, "status": args.status}
    if args.slug:
        body["slug"] = args.slug
    key = "sync-create-" + hashlib.sha256(index.key(path).encode() + encode(content)).hexdigest()[:40]
    made = call("POST", "documents", body, {"Idempotency-Key": key})
    index.record(path, made, made["head"])
    print(f"{index.key(path)}: created document {made['id']} revision {made['head']}")


def push(args, index, path):
    content = read_copy(path)
    diagnose(content)
    if index.entry(path) is None and args.create:
        return create(args, index, path, content)
    entry, document = document_of(index, path)
    if revision(document["head"]) == content:
        index.record(path, document, document["head"])
        print(f"{index.key(path)}: unchanged, revision {document['head']}")
        return
    if entry["revision"] != document["head"]:
        raise Failure(f"{index.key(path)}: the document was saved in Bench Wiring after revision "
                      f"{entry['revision']} of this copy (now {document['head']}). "
                      "Compare, then pull or merge by hand", CONFLICT)
    key = "sync-" + hashlib.sha256(document["head"].encode() + encode(content)).hexdigest()[:40]
    saved = call("PUT", f"documents/{document['id']}", {"content": content},
                 {"If-Match": f'"{document["version"]}"', "Idempotency-Key": key})
    index.record(path, saved, saved["head"])
    print(f"{index.key(path)}: saved revision {saved['head']}")


def pull(args, index, path):
    if index.entry(path) is None:
        if not args.document:
            document_of(index, path)  # raises the explanation
        index.record(path, call("GET", f"documents/{args.document}"), None)
    entry, document = document_of(index, path)
    content = revision(document["head"])
    if path.exists() and path.read_bytes() != encode(content) and not args.overwrite:
        mine = read_copy(path)
        base = revision(entry["revision"]) if entry["revision"] else None
        if mine != content and mine != base:
            raise Failure(f"{index.key(path)} has changes that are not in Bench Wiring. "
                          "Push them first or give --overwrite to drop them", CONFLICT)
    path.write_bytes(encode(content))
    index.record(path, document, document["head"])
    print(f"{index.key(path)}: wrote revision {document['head']}")


def check(index, paths):
    different = []
    for path in paths or [COPIES / k for k in sorted(index.entries)]:
        try:
            entry, document = document_of(index, path)
        except Failure as error:
            different.append(str(error))
            continue
        name = index.key(path)
        if not path.exists():
            different.append(f"{name}: missing, document {document['id']}")
        elif path.read_bytes() != encode(revision(document["head"])):
            different.append(f"{name}: differs from revision {document['head']}")
        elif entry["revision"] != document["head"]:
            different.append(f"{name}: same as revision {document['head']}, the index still says "
                             f"{entry['revision']}. Run pull to record it")
        else:
            print(f"{name}: matches revision {document['head']}")
    if not paths:
        for copy in sorted(COPIES.glob("*.json")):
            if not copy.name.startswith(".") and index.key(copy) not in index.entries:
                different.append(f"{index.key(copy)}: not tracked in {INDEX}")
    for line in different:
        print(line)
    return DIFFERENT if different else 0


def watch(args, index, path, settle=2.0, poll=0.5):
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
                push(args, index, path)
                index.save()
            except Failure as error:
                print(error, file=sys.stderr)


def main(argv=None):
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(errors="replace")
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("command", choices=["push", "pull", "check"])
    parser.add_argument("files", nargs="*", type=Path, help="copies; check without files checks the whole index")
    parser.add_argument("--watch", action="store_true", help="push: send each save after a pause")
    parser.add_argument("--create", action="store_true", help="push: create a document for an untracked copy")
    parser.add_argument("--bench", default="3k5v", help="push --create: short name of its bench")
    parser.add_argument("--unbound", action="store_true", help="push --create: bind it to no bench")
    parser.add_argument("--slug", help="push --create: short name for links")
    parser.add_argument("--status", choices=["draft", "published"], default="draft")
    parser.add_argument("--document", help="pull: start tracking this copy as the document with this ID")
    parser.add_argument("--overwrite", action="store_true",
                        help="pull: replace a copy even when it has changes not in Bench Wiring")
    args = parser.parse_args(argv)
    if args.command != "check" and not args.files:
        parser.error("give the copy to sync")
    if (args.watch or args.document) and len(args.files) != 1:
        parser.error("--watch and --document work with one file")
    try:
        index = Index()
        index.library()
        if args.command == "check":
            return check(index, args.files)
        if args.watch:
            return watch(args, index, args.files[0])
        try:
            for path in args.files:
                (push if args.command == "push" else pull)(args, index, path)
        finally:
            index.save()
        return 0
    except Failure as error:
        print(error, file=sys.stderr)
        return error.code
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main())
