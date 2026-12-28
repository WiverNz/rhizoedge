#!/usr/bin/env python3
"""Checks the licences of all graphic assets (docs/licensing/assets.json).

    scripts/ui/assets.py                check the repository
    scripts/ui/assets.py --write        rebuild THIRD_PARTY_ASSETS.md, then check
    scripts/ui/assets.py --dist DIR     check the files of a built interface as well

A pass means that the metadata is complete and allowed. It does not prove that a
licence is valid: a person checks the source before an asset is added.
"""
import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import sys

REGISTRY = "docs/licensing/assets.json"
NOTICE = "THIRD_PARTY_ASSETS.md"
GRAPHIC = re.compile(
    r"\.(png|jpe?g|gif|svg|ico|icns|webp|avif|bmp|tiff?|pdf|woff2?|ttf|otf|eot|psd|ai|mp4|webm|mp3|wav)$", re.I)
SOURCE = re.compile(r"\.(rs|html|css|js)$")
EMBEDDED = re.compile(
    r"data:(?:image|font)/[a-z0-9.+-]+;base64,[A-Za-z0-9+/]{40}|@font-face|fonts\.g(?:oogleapis|static)\.com"
    r"|<(?:img|image|link)\b[^>]*(?:src|href)=\\?[\"']https?://", re.I)
# What may be used at all. Everything else, first of all NonCommercial and
# NoDerivatives, is refused. The last ones are not for the product.
ALLOWED = {"CC0-1.0", "PD-self", "CC-BY-2.0", "CC-BY-2.5", "CC-BY-3.0", "CC-BY-4.0", "OFL-1.1", "MIT", "Apache-2.0",
           "LicenseRef-X11-Misc-Fixed", "LicenseRef-OpenAI-Output", "LicenseRef-Rhizo-Edge-Proprietary"}
SHARE_ALIKE = {"CC-BY-SA-3.0", "CC-BY-SA-4.0", "CERN-OHL-S-2.0"}
REPOSITORY_ONLY = {"LicenseRef-Pico-SDK"}
THIRD_PARTY = ("title", "source_url", "attribution", "retrieved", "modifications", "evidence")
ALWAYS = ("id", "kind", "origin", "distribution", "license", "author", "verification")
STATUS = {"verified", "owner_to_confirm", "unconfirmed"}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def files(root):
    """Everything that Git tracks or would add."""
    out = subprocess.check_output(["git", "ls-files", "-co", "--exclude-standard", "-z"], cwd=root)
    return sorted({n for n in out.decode().split("\0") if n and (root / n).is_file()})


def check_asset(root, asset, licenses):
    """The problems of one entry."""
    name = asset.get("id", "?")
    bad = [f"{name}: '{key}' is missing" for key in ALWAYS if not asset.get(key)]
    if bad:
        return bad
    code = asset["license"]
    terms = licenses.get(code)
    if code not in ALLOWED | SHARE_ALIKE | REPOSITORY_ONLY or not terms:
        return [f"{name}: the licence '{code}' is unknown or not allowed"]
    if not str(terms.get("url", "")).startswith("https://"):
        bad.append(f"{name}: the licence '{code}' has no link")
    if asset["origin"] not in ("own", "generated", "third_party"):
        bad.append(f"{name}: unknown origin")
    if asset["distribution"] not in ("product", "runtime", "repository"):
        bad.append(f"{name}: unknown distribution")
    status = asset["verification"].get("status")
    if status not in STATUS or not asset["verification"].get("basis"):
        bad.append(f"{name}: the verification needs a status and a basis")
    if status == "unconfirmed":
        bad.append(f"{name}: the right to use it is not confirmed, remove it")
    if asset["distribution"] == "product":
        if status != "verified":
            bad.append(f"{name}: only verified assets may enter the product")
        if code not in ALLOWED:
            bad.append(f"{name}: '{code}' may not enter the product without a decision of the owner")
        if not (terms.get("commercial") and terms.get("redistribute")):
            bad.append(f"{name}: '{code}' does not allow commercial distribution")
    if asset["origin"] == "third_party":
        bad += [f"{name}: '{key}' is missing" for key in THIRD_PARTY if not asset.get(key)]
        if not str(asset.get("source_url", "")).startswith("https://"):
            bad.append(f"{name}: the source needs an https link")
        if not terms.get("modify") and asset.get("modifications") != "None.":
            bad.append(f"{name}: '{code}' does not allow changes")
        credit = str(asset.get("attribution", ""))
        if terms.get("attribution") and code not in REPOSITORY_ONLY and not (
                asset["author"] in credit and terms["name"] in credit):
            bad.append(f"{name}: the attribution must name the author and the licence")
        proof = root / str(asset.get("evidence") or "-")
        if not proof.is_file():
            bad.append(f"{name}: the evidence is missing")
        else:
            text = proof.read_text(encoding="utf-8")
            if asset.get("source_url", "-") not in text or terms["url"] not in text:
                bad.append(f"{name}: the evidence names another source or licence")
    if asset.get("path"):
        path = root / asset["path"]
        if not path.is_file():
            bad.append(f"{name}: {asset['path']} does not exist")
        elif digest(path) != asset.get("sha256"):
            bad.append(f"{name}: {asset['path']} was changed, check it and update its sha256")
    return bad


def check(root, registry, dist=None, names=None):
    """All problems of the repository."""
    assets, licenses = registry["assets"], registry["licenses"]
    bad = [line for asset in assets for line in check_asset(root, asset, licenses)]
    ids = [a.get("id") for a in assets]
    bad += [f"{i}: used twice" for i in sorted({i for i in ids if ids.count(i) > 1}, key=str)]
    known = {a["path"]: a for a in assets if a.get("path")}
    drawn = {s for a in assets for s in a.get("sources", [])}
    names = files(root) if names is None else names
    for name in names:
        if GRAPHIC.search(name) and name not in known:
            bad.append(f"{name}: not registered in {REGISTRY}")
        if SOURCE.search(name) and "/tests/" not in name:
            text = (root / name).read_text(encoding="utf-8", errors="replace")
            if EMBEDDED.search(text):
                bad.append(f"{name}: embeds or loads a picture or font from outside")
            if name.startswith("ui/") and "<path d=\"" in text and name not in drawn:
                bad.append(f"{name}: draws icons that are not registered")
    if dist:
        product = {a["sha256"] for a in assets if a["distribution"] == "product" and a.get("sha256")}
        for path in sorted(p for p in dist.rglob("*") if p.is_file() and GRAPHIC.search(p.name)):
            if digest(path) not in product:
                bad.append(f"{path}: not registered for the product")
    return bad


def yes(value):
    return "yes" if value else "no"


def cell(text):
    return str(text).replace("|", "\\|").replace("\n", " ")


BARE_URL = re.compile(r"(?<![(<\[])\bhttps?://[^\s|)>]+")


def prose(text):
    """A table cell of free text: bare addresses become autolinks (MD034)."""
    return BARE_URL.sub(lambda m: f"<{m.group(0)}>", cell(text))


def rule(columns):
    """A table's separator row, spaced like its cells (MD060)."""
    return "| " + " | ".join(["---"] * columns) + " |"


def notice(registry):
    """The text of THIRD_PARTY_ASSETS.md."""
    assets, licenses = registry["assets"], registry["licenses"]
    out = ["# Third-party assets", "",
           f"Made from [{REGISTRY}]({REGISTRY}) by `scripts/ui/assets.py --write`. Do not edit it by hand.",
           "The rules stand in [docs/licensing](docs/licensing/README.md). Software libraries are not listed here.", ""]
    groups = (("In the product", "product", "Delivered with the interface or the firmware."),
              ("Shown at run time", "runtime",
               "Read from a running Bench Wiring and kept by the Hub. Not part of a release."),
              ("Only in the repository", "repository", "Documents. Never part of a build."))
    for title, where, note in groups:
        out += [f"## {title}", "", note, "",
                "| Asset | Author | Licence | Source | Changes | Evidence |", rule(6)]
        for a in (a for a in assets if a["distribution"] == where and a["origin"] == "third_party"):
            terms = licenses[a["license"]]
            label = a.get("species") or a["title"]
            file = f"[{cell(label)}]({a['path']})" if a.get("path") else cell(label)
            link = a["source_url"].replace("(", "%28").replace(")", "%29")
            out.append(f"| {file} | {cell(a['author'])} | [{terms['name']}]({terms['url']}) | [{cell(a['title'])}]({link})"
                       f" | {prose(a['modifications'])} | [record]({a['evidence']}) |")
        out.append("")
    out += ["## Own and generated work", "", "| Asset | File | Basis | Status |", rule(4)]
    for a in (a for a in assets if a["origin"] != "third_party"):
        where = a.get("path") or ", ".join(a.get("sources", [])) or a.get("source_url", "")
        out.append(f"| {a['id']} | {prose(where)} | {prose(a['verification']['basis'])} | {a['verification']['status']} |")
    out += ["", "## Licences", "", "| Licence | Commercial use | Changes | Redistribution | Attribution | Share alike |",
            rule(6)]
    for code in dict.fromkeys(a["license"] for a in assets):
        t = licenses[code]
        out.append(f"| [{t['name']}]({t['url']}) | " + " | ".join(
            yes(t[k]) for k in ("commercial", "modify", "redistribute", "attribution", "share_alike")) + " |")
    return "\n".join(out) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--write", action="store_true", help=f"rebuild {NOTICE}")
    parser.add_argument("--dist", type=pathlib.Path, help="folder of a built interface")
    args = parser.parse_args()
    root = pathlib.Path(__file__).resolve().parents[2]
    registry = json.loads((root / REGISTRY).read_text(encoding="utf-8"))
    bad = check(root, registry, args.dist)
    if not bad:
        text = notice(registry)
        if args.write:
            (root / NOTICE).write_text(text, encoding="utf-8", newline="\n")
        elif not (root / NOTICE).is_file() or (root / NOTICE).read_text(encoding="utf-8") != text:
            bad.append(f"{NOTICE} is out of date, run scripts/ui/assets.py --write")
    for line in bad:
        print(f"error: {line}", file=sys.stderr)
    if bad:
        return 1
    waiting = [a["id"] for a in registry["assets"] if a["verification"]["status"] == "owner_to_confirm"]
    print(f"{len(registry['assets'])} assets registered. This checks the metadata, not whether a licence is valid.")
    if waiting:
        print("The owner still has to confirm: " + ", ".join(waiting))
    return 0


if __name__ == "__main__":
    sys.exit(main())
