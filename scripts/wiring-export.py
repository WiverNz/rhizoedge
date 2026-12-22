#!/usr/bin/env python3
"""Exports from Bench Wiring how the Components of a Node are wired, for the UI.

Bench Wiring keeps the drawing, the part catalog and the tracing of nets. This
script asks its local API and writes docs/wiring/nodes/<node id>.json. It only
reads: no drawing and no Hub is changed.

  scripts/wiring-export.py NODE DIAGRAM PART COMPONENT=PART...   say what is what
  scripts/wiring-export.py                                       export all again
  scripts/wiring-export.py --check                               exit 1 when old

PART is the id of a part in the drawing. Only a person knows which drawn board
is which Node, so it is never guessed.
"""
import json
import os
import sys
import urllib.error
import urllib.request
from collections import deque
from pathlib import Path

API = os.environ.get("BENCH_WIRING_URL", "http://localhost:8765")
FOLDER = Path(__file__).resolve().parents[1] / "docs" / "wiring" / "nodes"
POWER = {"ground", "supply", "supply-input", "supply-output"}


def ask(path, body=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(API + path, data, {"Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=20) as answer:
        return json.load(answer)


def nets_of(pairs):
    """Joins the pairs of contacts to nets."""
    nets = []
    for pair in pairs:
        joined = set(pair)
        apart = []
        for net in nets:
            if net & joined:
                joined |= net
            else:
                apart.append(net)
        nets = apart + [joined]
    return nets


def contact(part, pin):
    """The printed name, and for a controller pin its place on the header. Not
    for GND or 3V3: the drawing joins those pins and does not say which is used."""
    found = part["pins"][pin]
    return f"{found['name']} ({pin})" if found["role"] == "gpio" else found["name"]


def links(nets, parts, a, b):
    """Every net between two parts, signals first."""
    found = []
    for net in nets:
        ends = [sorted(k.split(":", 1)[1] for k in net if k.split(":", 1)[0] == x) for x in (a, b)]
        if not all(ends):
            continue
        roles = {parts[x]["pins"][p]["role"] for x, pins in zip((a, b), ends) for p in pins}
        kind = "ground" if "ground" in roles else "power" if roles & POWER else "signal"
        found.append({"from": contact(parts[a], ends[0][0]), "to": contact(parts[b], ends[1][0]), "kind": kind})
    return sorted(found, key=lambda x: (["signal", "power", "ground"].index(x["kind"]), x["from"]))


def chain(nets, parts, start, end, others):
    """The parts between the Node and a Component. Signals decide, because a
    shared ground would lead straight past a converter."""
    def path(powered):
        before, queue = {start: None}, deque([start])
        while queue:
            here = queue.popleft()
            if here == end:
                way = []
                while here:
                    way.append(here)
                    here = before[here]
                return way[::-1]
            for there in sorted(parts):
                if there in before or there in others:
                    continue
                if any(powered or x["kind"] == "signal" for x in links(nets, parts, here, there)):
                    before[there] = here
                    queue.append(there)
        return None
    return path(False) or path(True)


def export(node_id, diagram, node, components, drawing, plan, catalog):
    known = {d["id"]: d for d in drawing["devices"]}
    for part in [node, *components.values()]:
        if part not in known:
            raise SystemExit(f"{diagram}: no part {part!r}. It has: {', '.join(known)}")
    parts = {}
    for part, device in known.items():
        entry = catalog(device["type"])
        if entry["category"] == "cable":
            continue
        parts[part] = {
            "type": device["type"], "name": entry["name"], "label": device.get("label", {}),
            "pins": {p["id"]: p for p in entry["pins"]["list"]},
        }
    nets = [{k for k in net if k.split(":", 1)[0] in parts} for net in nets_of(plan.get("requiredNets", []))]
    wired = {}
    for component, part in sorted(components.items()):
        way = chain(nets, parts, node, part, set(components.values()) - {part})
        if not way:
            print(f"{node_id}: {component} ({part}) is not joined to {node} in {diagram}", file=sys.stderr)
            continue
        steps = [{"part": b, "links": links(nets, parts, a, b)} for a, b in zip(way, way[1:])]
        # A supply or ground that runs past the parts between.
        aside = [] if len(way) == 2 else links(nets, parts, node, part)
        wired[component] = {"steps": steps, "aside": aside}
    shown = {node} | {s["part"] for w in wired.values() for s in w["steps"]}
    return {
        "node_id": node_id, "diagram": diagram, "diagram_updated_at": drawing["updatedAt"],
        "node": node, "components": dict(sorted(components.items())),
        "parts": {k: {f: parts[k][f] for f in ("type", "name", "label")} for k in sorted(shown)},
        "wired": wired,
    }


def load(node_id, diagram, node, components):
    drawing = ask(f"/api/files/{diagram}")["diagram"]
    plan = ask("/api/solder-plan", {"board": {"type": "perfboard"}, "diagram": drawing})["diagram"]
    seen = {}

    def catalog(kind):
        if kind not in seen:
            # Without this a long list of pins is cut.
            seen[kind] = ask(f"/api/catalog/components/{kind}?pins=all")
        return seen[kind]
    result = export(node_id, diagram, node, components, drawing, plan, catalog)
    return json.dumps(result, ensure_ascii=False, indent=2) + "\n"


def main(args):
    check = args == ["--check"]
    if check or not args:
        jobs = [json.loads(f.read_text(encoding="utf-8")) for f in sorted(FOLDER.glob("*.json"))]
        jobs = [(j["node_id"], j["diagram"], j["node"], j["components"]) for j in jobs]
    elif len(args) >= 4 and all("=" in a for a in args[3:]):
        jobs = [(*args[:3], dict(a.split("=", 1) for a in args[3:]))]
    else:
        raise SystemExit(__doc__)
    old = 0
    for job in jobs:
        file = FOLDER / f"{job[0]}.json"
        text = load(*job)
        if file.exists() and file.read_text(encoding="utf-8") == text:
            print(f"{job[0]}: up to date")
        elif check:
            print(f"{job[0]}: the drawing changed, run scripts/wiring-export.py")
            old = 1
        else:
            FOLDER.mkdir(parents=True, exist_ok=True)
            file.write_text(text, encoding="utf-8", newline="\n")
            print(f"{job[0]}: written")
    return old


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except urllib.error.HTTPError as error:
        sys.exit(f"Bench Wiring refused: {error.read().decode()[:300]}")
    except urllib.error.URLError as error:
        sys.exit(f"Bench Wiring does not answer at {API}: {error.reason}")
