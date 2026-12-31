#!/usr/bin/env python3
"""Push, pull and check docs/wiring copies against a stand-in Bench Wiring."""
import json
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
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

    def save(self, doc, content):
        rid = f"r{len(self.revisions) + 1}"
        self.revisions[rid] = content
        doc.update(head=rid, version=doc["version"] + 1)
        self.saves.append(rid)
        return doc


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
                return self.reply(200, {"installation": lib.installation})
            if parts == ["benches"]:
                return self.reply(200, [{"id": "b1", "slug": "3k5v"}])
            if parts[0] == "documents":
                return self.reply(200, lib.documents[parts[1]])
            self.reply(200, {"id": parts[1], "content": lib.revisions[parts[1]]})

        def do_POST(self):
            body = self.body()
            if self.path == "/api/diagnostics":
                if body["diagram"].get("bad"):
                    return self.reply(422, {"error": {"message": "invalid"}})
                return self.reply(200, {"electrical": {"steps": []}, "layout": {"warnings": []}})
            doc = {"id": "d2", "slug": body.get("slug"), "bench": body["bench"], "head": None, "version": 0}
            lib.documents["d2"] = doc
            self.reply(200, lib.save(doc, body["content"]))

        def do_PUT(self):
            doc = lib.documents[self.path.split("/")[-1]]
            if self.headers["If-Match"] != f'"{doc["version"]}"':
                return self.reply(412, {"error": {"message": "Review concurrent changes"}})
            self.reply(200, lib.save(doc, self.body()["content"]))

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class SyncTests(unittest.TestCase):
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
                  patch.object(sync, "INDEX", self.dir / "links" / "documents.json")):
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


if __name__ == "__main__":
    unittest.main()
