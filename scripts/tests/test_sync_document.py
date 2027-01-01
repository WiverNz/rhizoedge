#!/usr/bin/env python3
"""Push, pull, check and sync docs/wiring copies against a stand-in Bench Wiring."""
import io
import json
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from contextlib import redirect_stdout
from unittest.mock import patch
from script_test import load_script

sync = load_script("wiring/sync-document.py")


class Library:
    """Just the routes the tool uses, with the same version rule as Bench Wiring."""

    def __init__(self):
        self.installation = "inst-1"
        self.revisions = {"r1": {"version": 2, "kind": "state", "title": "A"}}
        self.documents = {"d1": {"id": "d1", "slug": "a", "bench": "b1", "head": "r1", "version": 1}}
        self.saves = []
        self.events = []
        self.lock = threading.Lock()

    def save(self, doc, content, actor="agent", created=False):
        with self.lock:
            rid = f"r{len(self.revisions) + 1}"
            self.revisions[rid] = content
            doc.update(head=rid, version=doc["version"] + 1)
            self.saves.append(rid)
            self.events.append({"cursor": len(self.events) + 1, "actor": actor, "entity": doc["id"],
                                "type": "document.create" if created else "document.save",
                                "payload": dict(doc)})
            return doc

    def create(self, slug, bench, content, actor="person"):
        did = f"d{len(self.documents) + 1}"
        doc = {"id": did, "slug": slug, "bench": bench, "head": None, "version": 0}
        self.documents[did] = doc
        return self.save(doc, content, actor, created=True)

    def page(self, after):
        items = [e for e in self.events if e["cursor"] > after]
        return {"installation": self.installation, "cursor": items[-1]["cursor"] if items else len(self.events),
                "items": items}


def serve(lib):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, status, body):
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def body(self):
            return json.loads(self.rfile.read(int(self.headers["Content-Length"])))

        def do_GET(self):
            parts = self.path[5:].split("/")
            if parts == ["info"]:
                return self.reply(200, {"installation": lib.installation, "cursor": len(lib.events)})
            if parts[0].startswith("events?"):
                query = dict(q.split("=") for q in parts[0].split("?")[1].split("&"))
                end = time.monotonic() + min(float(query["wait"]), 0.5)
                while not lib.page(int(query["after"]))["items"] and time.monotonic() < end:
                    time.sleep(0.02)
                return self.reply(200, lib.page(int(query["after"])))
            if parts == ["benches"]:
                return self.reply(200, [{"id": "b1", "slug": "d01-bench01"}])
            if parts[0] == "documents":
                return self.reply(200, lib.documents[parts[1]])
            self.reply(200, {"id": parts[1], "content": lib.revisions[parts[1]]})

        def do_POST(self):
            body = self.body()
            if self.path == "/api/diagnostics":
                if body["diagram"].get("bad"):
                    return self.reply(422, {"error": {"message": "invalid"}})
                return self.reply(200, {"electrical": {"steps": []}, "layout": {"warnings": []}})
            self.reply(200, lib.create(body.get("slug"), body["bench"], body["content"], "agent"))

        def do_PUT(self):
            doc = lib.documents[self.path.split("/")[-1]]
            if self.headers["If-Match"] != f'"{doc["version"]}"':
                return self.reply(412, {"error": {"message": "Review concurrent changes"}})
            self.reply(200, lib.save(doc, self.body()["content"]))

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class Bench(unittest.TestCase):
    """A stand-in library and an empty copies folder for each test."""

    def setUp(self):
        self.lib = Library()
        self.server = serve(self.lib)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        url = f"http://127.0.0.1:{self.server.server_port}"
        for p in (patch.object(sync, "URL", url), patch.object(sync, "COPIES", self.dir),
                  patch.object(sync, "INDEX", self.dir / "links" / "documents.json"),
                  patch.object(sync, "CONFLICTS", self.dir / "conflicts")):
            p.start()
            self.addCleanup(p.stop)
        self.file = self.dir / "state.json"

    def tool(self, *args, file=None):
        return sync.main([*args, str(file or self.file)])

    def edit(self, title, file=None):
        (file or self.file).write_bytes(sync.encode({"version": 2, "kind": "state", "title": title}))

    def index(self):
        return json.loads((self.dir / "links" / "documents.json").read_bytes())

    def track(self):
        self.assertEqual(self.tool("pull", "--document", "d1"), 0)


class SyncTests(Bench):

    def test_tracking_records_document_and_revision_not_the_name(self):
        self.track()
        self.assertEqual(self.index(), {"installation": "inst-1", "documents": {
            "state.json": {"document": "d1", "bench": "b1", "slug": "a", "revision": "r1"}}})
        self.assertEqual(sync.main(["check"]), 0)

    def test_push_saves_once_and_records_the_new_revision(self):
        self.track()
        self.assertEqual(self.tool("push"), 0)
        self.assertEqual(self.lib.saves, [])
        self.edit("B")
        self.assertEqual(self.tool("push"), 0)
        self.assertEqual(self.tool("push"), 0)
        self.assertEqual(self.lib.saves, ["r2"])
        self.assertEqual(self.index()["documents"]["state.json"]["revision"], "r2")

    def test_a_file_with_the_same_name_elsewhere_or_untracked_changes_nothing(self):
        self.track()
        other = self.dir / "copy"
        other.mkdir()
        self.edit("Intruder", other / "state.json")
        self.assertEqual(self.tool("push", file=other / "state.json"), 1)
        self.edit("Intruder", self.dir / "a.json")
        self.assertEqual(self.tool("push", file=self.dir / "a.json"), 1)
        self.assertEqual(self.lib.saves, [])
        self.assertEqual(sync.main(["check"]), sync.DIFFERENT)

    def test_one_document_cannot_be_tracked_twice(self):
        self.track()
        self.edit("A", self.dir / "twin.json")
        self.assertEqual(sync.main(["pull", "--document", "d1", str(self.dir / "twin.json")]), 1)
        self.assertNotIn("twin.json", self.index()["documents"])

    def test_saved_in_bench_wiring_meanwhile_is_a_conflict(self):
        self.track()
        self.lib.save(self.lib.documents["d1"], {"version": 2, "kind": "state", "title": "UI"})
        self.edit("B")
        self.assertEqual(self.tool("push"), sync.CONFLICT)
        self.assertEqual(self.lib.revisions[self.lib.documents["d1"]["head"]]["title"], "UI")
        self.assertEqual(self.tool("pull"), sync.CONFLICT)
        self.assertEqual(self.tool("pull", "--overwrite"), 0)
        self.assertEqual(json.loads(self.file.read_bytes())["title"], "UI")

    def test_another_installation_is_refused(self):
        self.track()
        self.lib.installation = "inst-2"
        self.edit("B")
        self.assertEqual(self.tool("push"), 1)
        self.assertEqual(sync.main(["check"]), 1)
        self.assertEqual(self.lib.saves, [])

    def test_invalid_content_is_not_sent(self):
        self.track()
        self.file.write_bytes(sync.encode({"version": 2, "bad": True}))
        self.assertEqual(self.tool("push"), 1)
        self.file.write_bytes(sync.encode({"version": 1}))
        self.assertEqual(self.tool("push"), 1)
        self.assertEqual(self.lib.saves, [])

    def test_create_binds_the_named_bench_and_tracks_the_copy(self):
        new = self.dir / "new.json"
        self.edit("New", new)
        self.assertEqual(sync.main(["push", "--create", "--slug", "new", str(new)]), 0)
        self.assertEqual(self.lib.documents["d2"]["bench"], "b1")
        self.assertEqual(self.index()["documents"]["new.json"]["document"], "d2")
        self.assertEqual(sync.main(["check", str(new)]), 0)


class LiveSyncTests(Bench):
    """sync: both directions at once, with the event log and the files."""

    def start(self, adopt=None):
        self.out = io.StringIO()
        self.stop = threading.Event()
        runner = sync.Sync(adopt, settle=0.2, poll=0.05, wait=1, out=self.out)
        thread = threading.Thread(target=runner.run, args=(self.stop,), daemon=True)
        thread.start()
        self.addCleanup(thread.join, 5)
        self.addCleanup(self.stop.set)
        self.until(lambda: "Syncing" in self.out.getvalue())

    def until(self, test, seconds=5):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if test():
                return
            time.sleep(0.05)
        self.fail(f"timed out; output: {self.out.getvalue()}")

    def title(self, file=None):
        return json.loads((file or self.file).read_bytes())["title"]

    def head(self):
        return self.lib.revisions[self.lib.documents["d1"]["head"]]

    def test_changes_made_while_stopped_go_to_the_side_that_lacks_them(self):
        self.track()
        self.edit("File")
        self.start()
        self.until(lambda: self.head()["title"] == "File")
        self.stop.set()
        time.sleep(0.2)
        self.lib.save(self.lib.documents["d1"], {"version": 2, "kind": "state", "title": "UI"}, "person")
        self.start()
        self.until(lambda: self.title() == "UI")
        self.assertEqual(len(self.lib.saves), 2)
        self.assertEqual(self.index()["documents"]["state.json"]["revision"], self.lib.documents["d1"]["head"])

    def test_an_editor_save_reaches_the_file_and_a_file_save_reaches_the_library_once(self):
        self.track()
        self.start()
        self.lib.save(self.lib.documents["d1"], {"version": 2, "kind": "state", "title": "UI"}, "person")
        self.until(lambda: self.title() == "UI")
        self.edit("File")
        self.until(lambda: self.head()["title"] == "File")
        time.sleep(1)
        self.assertEqual(len(self.lib.saves), 2)
        self.assertEqual(self.index()["documents"]["state.json"]["revision"], self.lib.documents["d1"]["head"])

    def test_changes_on_both_sides_overwrite_nothing(self):
        self.track()
        self.edit("File")
        self.lib.save(self.lib.documents["d1"], {"version": 2, "kind": "state", "title": "UI"}, "person")
        self.start()
        conflict = self.dir / "conflicts" / "state.library.json"
        self.until(conflict.exists)
        self.assertEqual(self.title(), "File")
        self.assertEqual(self.head()["title"], "UI")
        self.assertEqual(json.loads(conflict.read_bytes())["title"], "UI")
        self.assertEqual(self.index()["documents"]["state.json"]["revision"], "r1")
        with redirect_stdout(io.StringIO()):
            self.assertEqual(self.tool("push", "--force-after-review"), 0)
        self.until(lambda: "matches revision" in self.out.getvalue().split("conflict")[-1])
        self.assertEqual(self.head()["title"], "File")

    def test_an_invalid_copy_is_held_until_it_is_fixed(self):
        self.track()
        self.start()
        self.file.write_bytes(b"{ not json")
        self.until(lambda: "not sent" in self.out.getvalue())
        self.file.write_bytes(sync.encode({"version": 2, "bad": True}))
        self.until(lambda: self.out.getvalue().count("not sent") == 2)
        self.edit("Fixed")
        self.until(lambda: self.head()["title"] == "Fixed")
        self.assertEqual(len(self.lib.saves), 1)

    def test_new_documents_are_adopted_only_when_asked(self):
        self.track()
        self.start()
        self.lib.create("plain", "b1", {"version": 2, "kind": "procedure", "title": "Plain"})
        self.until(lambda: "Syncing" in self.out.getvalue())
        time.sleep(0.5)
        self.assertFalse((self.dir / "plain.json").exists())
        self.stop.set()
        time.sleep(0.2)
        self.start(adopt="b1")
        self.lib.create(None, "other", {"version": 2, "kind": "procedure", "title": "Other"})
        self.lib.create("m12", "b1", {"version": 2, "kind": "procedure", "title": "M12"})
        self.until(lambda: (self.dir / "m12.json").exists())
        self.assertEqual(self.title(self.dir / "m12.json"), "M12")
        docs = self.index()["documents"]
        self.assertEqual(docs["m12.json"]["document"], "d4")
        self.assertNotIn("plain.json", docs)
        self.assertEqual(len(docs), 2)

    def test_a_tracked_copy_edited_in_the_library_is_followed_not_resent(self):
        self.track()
        self.start()
        for n in range(3):
            self.lib.save(self.lib.documents["d1"], {"version": 2, "kind": "state", "title": f"UI{n}"}, "person")
        self.until(lambda: self.title() == "UI2")
        time.sleep(0.8)
        self.assertEqual(len(self.lib.saves), 3)


if __name__ == "__main__":
    unittest.main()
