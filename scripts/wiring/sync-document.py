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
overwriting. sync keeps running and does both: it follows the Bench Wiring
event log and the files, and moves each change to the side that did not make
it. A document changed on both sides since the index revision is a conflict:
nothing is overwritten and the library version is put in local/wiring-sync/.
sync also reports runs of the tracked procedures as lines that start with
"run ": a start, every step or action marked done or undone and by whom, so an
agent that reads its output sees progress on the real bench without polling.
No command assigns the recorded state of a bench or deletes a file.

Exit codes: 0 done, 1 error, 3 conflict, 4 check found differences.
"""
import argparse
import hashlib
import json
import os
import queue
import sys
import tempfile
import threading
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
# Library versions of conflicting documents, for comparison. Not tracked.
CONFLICTS = ROOT / "local" / "wiring-sync"
CONFLICT, DIFFERENT = 3, 4


class Failure(Exception):
    def __init__(self, message, code=1):
        super().__init__(message)
        self.code = code


def call(method, path, body=None, headers=None, timeout=30):
    data = None if body is None else json.dumps(body, ensure_ascii=False).encode()
    request = Request(f"{URL}/api/{path}", data=data, method=method,
                      headers={"Content-Type": "application/json", **(headers or {})})
    try:
        with urlopen(request, timeout=timeout) as response:
            return json.load(response)
    except HTTPError as error:
        try:
            message = json.load(error)["error"]["message"]
        except (ValueError, KeyError, TypeError):
            message = error.reason
        finally:
            error.close()
        raise Failure(f"Bench Wiring answered {error.code} to {method} {path}: {message}",
                      CONFLICT if error.code == 412 else 1) from None
    except URLError as error:
        raise Failure(f"Bench Wiring is not reachable at {URL}: {error.reason}") from None


def encode(content):
    """The one byte form of a copy and of the index, so Git shows only real changes."""
    return (json.dumps(content, ensure_ascii=False, indent=2) + "\n").encode()


def file_io(operation, *args):
    """On Windows an open reader and a rename can briefly block each other."""
    retries = 5 if sys.platform == "win32" else 0
    for attempt in range(retries + 1):
        try:
            return operation(*args)
        except PermissionError as error:
            if attempt == retries:
                raise Failure(str(error)) from error
            time.sleep(0.01)


def write_atomic(path, data):
    """A concurrent sync must see either the previous JSON or the complete new one."""
    try:
        fd, name = tempfile.mkstemp(dir=path.parent, suffix=".tmp")
        try:
            with os.fdopen(fd, "wb") as temp:
                temp.write(data)
            file_io(os.replace, name, path)
        except BaseException:
            Path(name).unlink(missing_ok=True)
            raise
    except OSError as error:
        raise Failure(f"Cannot save {path}: {error}") from error


def read_copy(path):
    try:
        content = json.loads(file_io(path.read_bytes))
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
            data = json.loads(file_io(INDEX.read_bytes))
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
        encoded = encode(data)
        if not INDEX.exists() or file_io(INDEX.read_bytes) != encoded:
            write_atomic(INDEX, encoded)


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


def words(text):
    """English text of a translated field, or any text there is."""
    if isinstance(text, dict):
        return text.get("en") or next(iter(text.values()), "")
    return text or ""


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
    if entry["revision"] != document["head"] and not args.force_after_review:
        raise Failure(f"{index.key(path)}: the document was saved in Bench Wiring after revision "
                      f"{entry['revision']} of this copy (now {document['head']}). "
                      "Compare, then pull --overwrite, or merge into the copy and "
                      "push --force-after-review", CONFLICT)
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
    if path.exists() and file_io(path.read_bytes) != encode(content) and not args.overwrite:
        mine = read_copy(path)
        base = revision(entry["revision"]) if entry["revision"] else None
        if mine != content and mine != base:
            raise Failure(f"{index.key(path)} has changes that are not in Bench Wiring. "
                          "Push them first or give --overwrite to drop them", CONFLICT)
    write_atomic(path, encode(content))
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
        elif file_io(path.read_bytes) != encode(revision(document["head"])):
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


class Sync:
    """Both directions at once, for the copies in the index, until stopped.

    Every change on either side leads to the same three-way comparison of the
    copy, the revision in the index and the current revision, so a change that
    sync itself made comes back as a no-op and nothing is sent twice.
    """

    def __init__(self, adopt=None, settle=2.0, poll=0.5, wait=25, out=None):
        self.settle, self.poll, self.wait, self.out = settle, poll, wait, out
        self.installation = None
        self.adopt = adopt
        self.said = {}  # what was last reported per copy, to say it once
        self.seen = {}  # copy -> file state sync last saw or wrote
        self.changed = {}  # copy -> when its file last changed
        self.events = queue.Queue()
        self.revisions = {}  # revision -> (tracked copy or None, content), for runs

    def index(self):
        index = Index()
        if index.installation not in (None, self.installation):
            raise Failure(f"{INDEX} now belongs to installation {index.installation}")
        index.installation = self.installation
        return index

    def say(self, key, text, error=False):
        if self.said.get(key) != text:
            self.said[key] = text
            self.print(f"{key}: {text}", error)

    def print(self, text, error=False):
        print(text, file=self.out or (sys.stderr if error else sys.stdout), flush=True)

    @staticmethod
    def stamp(path):
        try:
            state = path.stat()
            return state.st_mtime_ns, state.st_size
        except FileNotFoundError:
            return None

    def write(self, path, content):
        path.parent.mkdir(parents=True, exist_ok=True)
        write_atomic(path, encode(content))
        self.seen[path] = self.stamp(path)

    def reconcile(self, key):
        index = self.index()
        entry = index.entries.get(key)
        if entry is None:
            return
        path = COPIES / key
        try:
            document = call("GET", f"documents/{entry['document']}")
        except Failure as error:
            return self.say(key, f"paused: {error}", True)
        if document.get("bench") != entry.get("bench"):
            return self.say(key, f"paused: the document is now on bench {document.get('bench')}, "
                                 f"the index says {entry.get('bench')}", True)
        head = document["head"]
        try:
            mine = read_copy(path) if path.exists() else None
        except Failure as error:
            return self.say(key, f"not sent: {error}", True)
        library = revision(head)
        if mine is None or (mine == library and entry["revision"] != head):
            if mine is None:
                self.write(path, library)
            index.record(path, document, head)
            index.save()
            return self.say(key, f"wrote revision {head}" if mine is None else f"matches revision {head}")
        if mine == library:
            return self.say(key, f"matches revision {head}")
        if entry["revision"] == head:
            try:
                diagnose(mine)
            except Failure as error:
                return self.say(key, f"not sent: {error}", True)
            saved = call("PUT", f"documents/{document['id']}", {"content": mine},
                         {"If-Match": f'"{document["version"]}"',
                          "Idempotency-Key": "sync-" + hashlib.sha256(
                              head.encode() + encode(mine)).hexdigest()[:40]})
            index.record(path, saved, saved["head"])
            index.save()
            return self.say(key, f"saved revision {saved['head']}")
        base = revision(entry["revision"]) if entry["revision"] else None
        if mine == base:
            self.write(path, library)
            index.record(path, document, head)
            index.save()
            return self.say(key, f"wrote revision {head}")
        theirs = CONFLICTS / (key.removesuffix(".json") + ".library.json")
        theirs.parent.mkdir(parents=True, exist_ok=True)
        write_atomic(theirs, encode(library))
        self.say(key, f"conflict: changed in the copy and in Bench Wiring (revision {head}) since "
                      f"revision {entry['revision']}. Bench Wiring's version is in {theirs}. "
                      f"Keep it with pull --overwrite, or merge into the copy and "
                      f"push --force-after-review", True)

    def procedure(self, rid):
        """The tracked copy and content of a run's revision, or None if untracked."""
        if rid not in self.revisions:
            r = call("GET", f"revisions/{rid}")
            self.revisions[rid] = (self.index().owner(r["document"]), r["content"])
        return self.revisions[rid]

    def progress(self, run):
        key, content = self.procedure(run["revision"])
        steps = content.get("steps", [])
        done = [s for s in steps if run["marks"].get(s["id"])]
        nxt = next((i for i, s in enumerate(steps, 1) if not run["marks"].get(s["id"])), None)
        text = f"{len(done)}/{len(steps)} steps done"
        if nxt:
            text += f", next step {nxt} \"{words(steps[nxt - 1].get('title'))}\""
        return key, text

    def report_run(self, event):
        run = call("GET", f"runs/{event['entity']}")
        key, content = self.procedure(run["revision"])
        if key is None:
            return
        head = f"run {run['id'][:8]} {key}:"
        by = event.get("actor", "?")
        if event["type"] == "run.start":
            payload = event.get("payload") or {}
            if payload.get("previous"):
                dropped = ", ".join(payload.get("dropped") or []) or "none"
                return self.print(f"{head} continues run {payload['previous'][:8]} at revision {run['revision']} "
                                  f"after a save by {by}; marks dropped for changed items: {dropped}; "
                                  f"{self.progress(run)[1]}")
            return self.print(f"{head} started by {by} at revision {run['revision']}, {self.progress(run)[1]}")
        if event["type"] == "run.supersede":
            return self.print(f"{head} closed, continued as run {run.get('next', '?')[:8]}")
        if event["type"] != "run.mark":
            return self.print(f"{head} {event['type']} by {by}, {self.progress(run)[1]}")
        payload = event["payload"]
        steps = content.get("steps", [])
        i = next((n for n, st in enumerate(steps, 1) if st["id"] == payload["step"]), None)
        what = f"step {i} \"{words(steps[i - 1].get('title'))}\"" if i else f"step {payload['step']}"
        if i and payload.get("action"):
            actions = steps[i - 1].get("actions") or []
            j = next((n for n, a in enumerate(actions, 1) if a["id"] == payload["action"]), None)
            what += f" action {j} \"{words(actions[j - 1].get('title'))}\"" if j else f" action {payload['action']}"
        state = "done" if payload.get("completed") else "undone"
        self.print(f"{head} {what} {state} by {by}; {self.progress(run)[1]}"
                   + ("; run completed" if run.get("status") == "completed" else ""))

    def active_runs(self):
        for run in call("GET", "runs"):
            if run.get("status") == "active" and self.procedure(run["revision"])[0]:
                run = call("GET", f"runs/{run['id']}")
                key, text = self.progress(run)
                self.print(f"run {run['id'][:8]} {key}: active at revision {run['revision']}, {text}")

    def take(self, event):
        if event["type"].startswith("run."):
            return self.report_run(event)
        if not event["type"].startswith("document."):
            return
        index = self.index()
        key = index.owner(event["entity"])
        if key:
            if COPIES / key in self.changed:
                return  # the copy is being edited: compare once it settles
            return self.reconcile(key)
        payload = event.get("payload") or {}
        if (event["type"] == "document.create" and self.adopt
                and payload.get("bench") == self.adopt and payload.get("head")):
            name = f"{payload.get('slug') or payload['id']}.json"
            path = COPIES / name
            if path.exists():
                return self.say(name, f"not adopted: the file exists, document {payload['id']}", True)
            self.write(path, revision(payload["head"]))
            index.record(path, payload, payload["head"])
            index.save()
            self.say(name, f"adopted document {payload['id']} revision {payload['head']}")

    def listen(self, cursor, stop):
        while not stop.is_set():
            try:
                page = call("GET", f"events?after={cursor}&wait={self.wait}", timeout=self.wait + 15)
            except Failure as error:
                self.events.put(("error", str(error)))
                stop.wait(5)
                continue
            for item in page["items"]:
                self.events.put(("event", item))
            cursor = page["cursor"]

    def run(self, stop=None):
        stop = stop or threading.Event()
        self.installation = call("GET", "info")["installation"]
        cursor = call("GET", "info")["cursor"]
        keys = sorted(self.index().entries)
        self.print(f"Syncing {len(keys)} copies in {COPIES} with {URL}"
                   + (" and adopting new documents of the bench" if self.adopt else "")
                   + ". Ctrl+C stops.")
        for key in keys:
            self.reconcile(key)
            self.seen[COPIES / key] = self.stamp(COPIES / key)
        self.active_runs()
        threading.Thread(target=self.listen, args=(cursor, stop), daemon=True).start()
        while not stop.is_set():
            try:
                kind, item = self.events.get(timeout=self.poll)
                if kind == "error":
                    self.say("events", item, True)
                else:
                    self.said.pop("events", None)
                    self.take(item)
            except queue.Empty:
                pass
            except Failure as error:
                self.print(str(error), True)
            try:
                self.files()
            except Failure as error:
                self.print(str(error), True)

    def files(self):
        now = time.monotonic()
        for key in sorted(self.index().entries):
            path = COPIES / key
            state = self.stamp(path)
            if path not in self.seen:
                self.seen[path] = state
            elif state != self.seen[path]:
                self.seen[path] = state
                self.changed[path] = now
        for path, when in list(self.changed.items()):
            if now - when >= self.settle:
                del self.changed[path]
                self.reconcile(path.relative_to(COPIES).as_posix())


def main(argv=None):
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(errors="replace")
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("command", choices=["push", "pull", "check", "sync"])
    parser.add_argument("files", nargs="*", type=Path,
                        help="copies; check without files checks the whole index; sync takes the folder")
    parser.add_argument("--watch", action="store_true", help="push: send each save after a pause")
    parser.add_argument("--create", action="store_true", help="push: create a document for an untracked copy")
    parser.add_argument("--bench", default="d01-bench01", help="push --create: short name of its bench")
    parser.add_argument("--unbound", action="store_true", help="push --create: bind it to no bench")
    parser.add_argument("--slug", help="push --create: short name for links")
    parser.add_argument("--status", choices=["draft", "published"], default="draft")
    parser.add_argument("--document", help="pull: start tracking this copy as the document with this ID")
    parser.add_argument("--overwrite", action="store_true",
                        help="pull: replace a copy even when it has changes not in Bench Wiring")
    parser.add_argument("--force-after-review", action="store_true",
                        help="push: save the copy over a newer revision you have compared and merged")
    parser.add_argument("--adopt", metavar="BENCH",
                        help="sync: track new documents created for this bench (short name) as <slug>.json")
    args = parser.parse_args(argv)
    if args.command == "sync":
        global COPIES, INDEX
        if len(args.files) > 1:
            parser.error("sync takes one folder")
        if args.files:
            COPIES = args.files[0].resolve()
            INDEX = COPIES / "links" / "documents.json"
    elif args.command != "check" and not args.files:
        parser.error("give the copy to sync")
    if (args.watch or args.document) and len(args.files) != 1:
        parser.error("--watch and --document work with one file")
    try:
        index = Index()
        index.library()
        if args.command == "check":
            return check(index, args.files)
        if args.command == "sync":
            adopt = None
            if args.adopt:
                found = [b for b in call("GET", "benches") if b.get("slug") == args.adopt]
                if not found:
                    raise Failure(f"No bench with short name {args.adopt}")
                adopt = found[0]["id"]
            index.save()
            return Sync(adopt).run()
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
