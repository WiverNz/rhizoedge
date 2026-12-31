#!/usr/bin/env python3
"""Common output contract for generated procedure exports."""
import json
from pathlib import Path


def emit(documents, args):
    import argparse
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--out", type=Path, required=True)
    opt = parser.parse_args(args)
    if not opt.check:
        opt.out.mkdir(exist_ok=True, parents=True)
    stale = []
    for name, body in documents:
        for i, step in enumerate(body["steps"], 1):
            step["id"] = f"s{i}"
            for j, action in enumerate(step.get("actions", []), 1):
                action["id"] = f"s{i}a{j}"
            for link in step.get("layout", {}).get("added", []):
                link.setdefault("evidence", "planned")
        for wire in body["wires"]:
            wire.setdefault("evidence", "planned")
        for device in body["devices"]:
            if device.get("mount"):
                device.setdefault("evidence", "planned")
        path = opt.out / f"{name}.json"
        data = (json.dumps(body, ensure_ascii=False, indent=2) + "\n").encode()
        if path.exists() and path.read_bytes() == data:
            continue
        if opt.check:
            stale.append(name)
        else:
            path.write_bytes(data)
    if stale:
        raise SystemExit("Stale exports: " + ", ".join(stale))
