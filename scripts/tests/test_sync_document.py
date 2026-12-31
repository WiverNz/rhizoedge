#!/usr/bin/env python3
"""Push, pull and check a docs/wiring copy against a stand-in Bench Wiring."""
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
        self.revisions = {"r1": {"version": 2, "kind": "state", "title": "A"}}
        self.documents = {"d1": {"id": "d1", "slug": "bench-a", "head": "r1", "version": 1}}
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
            path = self.path[5:]
            if path == "documents":
                return self.reply(200, list(lib.documents.values()))
            if path == "benches":
                return self.reply(200, [{"id": "b1", "slug": "3k5v"}])
            rid = path.split("/")[1]
            self.reply(200, {"id": rid, "content": lib.revisions[rid]})

        def do_POST(self):
            body = self.body()
            if self.path == "/api/diagnostics":
                if body["diagram"].get("bad"):
                    return self.reply(422, {"error": {"message": "invalid"}})
                return self.reply(200, {"electrical": {"steps": []}, "layout": {"warnings": []}})
            doc = {"id": "d2", "slug": body["slug"], "head": None, "version": 0}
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
        self.addCleanup(self.server.shutdown)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        url = f"http://127.0.0.1:{self.server.server_port}"
        for p in (patch.object(sync, "URL", url), patch.object(sync, "STATE", self.dir / "state")):
            p.start()
            self.addCleanup(p.stop)
        self.file = self.dir / "bench-a.json"

    def run_tool(self, *args):
        return sync.main([*args, str(self.file)])

    def edit(self, title):
        self.file.write_bytes(sync.encode({"version": 2, "kind": "state", "title": title}))

    def test_pull_then_push_one_revision_and_unchanged_twice(self):
        self.assertEqual(self.run_tool("pull"), 0)
        self.assertEqual(json.loads(self.file.read_bytes())["title"], "A")
        self.assertEqual(self.run_tool("push"), 0)
        self.assertEqual(self.lib.saves, [])
        self.edit("B")
        self.assertEqual(self.run_tool("push"), 0)
        self.assertEqual(self.run_tool("push"), 0)
        self.assertEqual(self.lib.saves, ["r2"])
        self.assertEqual(self.lib.revisions["r2"]["title"], "B")
        self.assertEqual(self.run_tool("check"), 0)

    def test_saved_in_bench_wiring_meanwhile_is_a_conflict(self):
        self.run_tool("pull")
        self.lib.save(self.lib.documents["d1"], {"version": 2, "kind": "state", "title": "UI"})
        self.edit("B")
        self.assertEqual(self.run_tool("push"), sync.CONFLICT)
        self.assertEqual(self.lib.revisions[self.lib.documents["d1"]["head"]]["title"], "UI")
        self.assertEqual(self.run_tool("pull"), sync.CONFLICT)
        self.assertEqual(self.run_tool("pull", "--overwrite"), 0)
        self.assertEqual(json.loads(self.file.read_bytes())["title"], "UI")

    def test_without_a_known_revision_a_different_file_is_not_sent(self):
        self.edit("B")
        self.assertEqual(self.run_tool("push"), sync.CONFLICT)
        self.assertEqual(self.lib.saves, [])
        self.assertEqual(self.run_tool("check"), sync.DIFFERENT)

    def test_invalid_content_and_unknown_names_change_nothing(self):
        self.file.write_bytes(sync.encode({"version": 2, "bad": True}))
        self.assertEqual(self.run_tool("push"), 1)
        self.file.write_bytes(sync.encode({"version": 1}))
        self.assertEqual(self.run_tool("push"), 1)
        self.edit("B")
        self.assertEqual(sync.main(["push", "--slug", "other", str(self.file)]), 1)
        self.assertEqual(self.lib.saves, [])

    def test_create_binds_the_named_bench(self):
        self.edit("New")
        self.assertEqual(sync.main(["push", "--create", "--slug", "new", str(self.file)]), 0)
        self.assertEqual(self.lib.documents["d2"]["slug"], "new")
        self.assertEqual(sync.main(["check", "--slug", "new", str(self.file)]), 0)


if __name__ == "__main__":
    unittest.main()
