"""Dashboard interaction checks with mocked Hub responses.

Run in Windows Python. Only the static dashboard has to be served. Every API
call is answered here, so no Hub, broker or Node is involved.

    python -X utf8 ui/rhizo-ui/tests/windows_interaction.py
    python -X utf8 ui/rhizo-ui/tests/windows_interaction.py --cdp http://127.0.0.1:9333

With --cdp the checks run in an already open WebView2 window (see README.md).
"""
import argparse
import datetime as dt
import json
import re
import time
from urllib.parse import parse_qs, urlparse
from playwright.sync_api import expect, sync_playwright

MIN, DAY = 60_000, 86_400_000
T0 = int(time.time()) // 10 * 10_000
SILENCE = (T0 - 30 * MIN, T0 - 24 * MIN)
FAULT = (T0 - 15 * MIN, T0 - 12 * MIN)
KINDS = {"soil_moisture": ("vwc_percent", 20), "soil_temperature": ("celsius", 22), "soil_ec": ("us_cm", 180)}
CORS = {"Access-Control-Allow-Origin": "*", "Access-Control-Allow-Headers": "content-type",
        "Access-Control-Allow-Methods": "GET, POST, PUT, DELETE"}
AUTOMATIC, SUSPECTED = T0 - 8 * MIN, T0 - 45 * MIN


def iso(ms):
    return dt.datetime.fromtimestamp(ms / 1000, dt.UTC).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def utc_ms(text):
    return round(dt.datetime.fromisoformat(text).timestamp() * 1000)


def value(kind, t):
    return KINDS[kind][1] + (t // 10_000) % 7 / 2


def node(name, **extra):
    return {"node_id": name, "name": None, "status": "online", "connectivity": "connected", "stale": False,
            "last_seen_at": iso(int(time.time() * 1000)), "sample_age_seconds": 1,
            "firmware_version": "rhizo-node-0.1.0",
            "sensors": [{"sensor_id": "soil-1", "point": "soil-1", "kinds": list(KINDS), "healthy": True,
                         "present": True, "calibrated": False, "errors": 0}], **extra}


def item(id, category, kind, origin, verification, start, **extra):
    """A timeline entry as Hub sends it."""
    end = extra.pop("end", None)
    return {"id": id, "source": "annotation", "category": category, "type": kind, "origin": origin,
            "verification": verification, "start": iso(start), "end": end and iso(end),
            "duration_ms": end and end - start, "time_basis": "user", "uncertainty_ms": None, "volume_ml": None,
            "requested_ml": None, "detail": None, "command_id": None, "plant_id": None, "sensor_id": None,
            "point": None, "note": None, "editable": origin == "user", "reviewable": origin == "detector",
            "revision": 1} | extra


NUMBER = {"kind": "number", "min": 0, "max": 500}
TYPES = [{"id": id, "label": label, "category": category, "icon": icon, "recordable": recordable, "inferred": not recordable,
          "volume": id == "external_watering", "needs_note": id == "note", "fields": fields}
         for id, label, category, icon, recordable, fields in (
             ("external_watering", "Manual external watering", "external_watering", "watering_can", True, []),
             ("plant_moved", "Plant moved", "other", "plant_moved", True, [
                 {"id": "from_location", "label": "From", "kind": "text", "max_length": 100},
                 {"id": "to_location", "label": "To", "kind": "text", "max_length": 100}]),
             ("soil_changed", "Soil changed", "other", "marker", True, []),
             ("storm", "Storm", "weather", "storm", True, [
                 {"id": "wind_kmh", "label": "Wind", "unit": "km/h"} | NUMBER,
                 {"id": "hail", "label": "Hail", "kind": "choice",
                  "options": [{"id": "yes", "label": "yes"}, {"id": "no", "label": "no"}]}]),
             ("meteor", "Meteor shower", "a later category", "a later icon", True, []),
             ("note", "Custom note", "other", "marker", True, []),
             ("suspected_watering", "Suspected watering", "suspected_watering", "suspected", False, []))]


def describe(row):
    """Adds what Hub takes from its registry."""
    kind = next((k for k in TYPES if k["id"] == row["type"]), None)
    if kind:
        row |= {"label": kind["label"], "icon": kind["icon"], "category": kind["category"],
                "details_text": [f"{k}: {v}" for k, v in (row.get("details") or {}).items()]}
    return row


def first_events():
    return [
        item("pump:w-1", "automatic_watering", "pump_run", "hub_automation", "node_confirmed", AUTOMATIC,
             end=AUTOMATIC + 18_000, source="pump_ledger", time_basis="result_receipt", volume_ml=38.0,
             requested_ml=40.0, revision=None),
        item("0" * 8 + "-0000-7000-8000-" + "0" * 12, "suspected_watering", "suspected_watering", "detector",
             "suspected", SUSPECTED, time_basis="sensor_data", uncertainty_ms=120_000, sensor_id="soil-1",
             point="soil-1", evidence={"moisture_before": 17.2, "moisture_after": 21.0, "threshold": 1.6,
                                       "temperature_change": 0.1, "scale": "uncalibrated"})]


def api_status(hub):
    counts = dict.fromkeys(("total", "online", "sleeping", "offline", "faulted", "sensors", "actuators", "displays"), 0)
    return {"as_of": iso(int(time.time() * 1000)), "hub": hub, "state": "ok", "uptime_seconds": 60,
            "mqtt": {"connected": True}, "database": {"used_bytes": 1000}, "nodes": counts, "problems": [],
            "disk": {"free_bytes": 1000, "total_bytes": 2000, "ok": True}, "problem_count": 0, "firmware_updates": None,
            "build": {"version": "9.8.7", "debug": False, "protocol_version": 1, "platform": "test/test"}}


class Hub:
    """A small stand-in for the REST API."""

    def __init__(self):
        self.queries, self.methods, self.writes, self.unsafe = [], set(), [], []
        self.items = first_events()
        self.mode, self.slow_node = "ok", None
        self.hub, self.renames = {"hub_id": "hub-1", "name": None}, []
        self.complete_from, self.coarser = None, []
        self.nodes = [node("node-a"), node("node-b"), node("node-empty"),
                        node("sim", firmware_version="0.1.0", status="offline", sensors=[
                            {"sensor_id": "soil-0", "point": "default", "kinds": ["soil_moisture"], "healthy": True,
                             "present": True, "calibrated": True, "errors": 0}])]

    def handle(self, route):
        request = route.request
        url = urlparse(request.url)
        if url.path == "/health/live":
            return route.fulfill(status=200, body="")
        query = {k: v[0] for k, v in parse_qs(url.query).items()}
        self.methods.add(request.method)
        if request.method == "PATCH":
            return self.rename(route, url.path, json.loads(request.post_data))
        if request.method not in ("GET", "OPTIONS") and "/annotations" not in url.path:
            self.unsafe.append((request.method, url.path))
        if self.mode == "down":
            return route.abort("connectionrefused")
        reply = lambda body, status=200: route.fulfill(status=status, json=body, headers=CORS)
        if url.path.endswith("/storage"):
            return reply({"database_bytes": 35e6, "free_disk_bytes": 2e10, "status": "low_disk",
                          "tiers": [{"resolution_seconds": 0, "keep_days": 30}, {"resolution_seconds": 900, "keep_days": None}],
                          "growth": {"total_bytes_after_1_year": 2.5e9, "per_day": [{"source": "raw_samples", "rows": 25920, "bytes": 13.7e6}]}})
        if url.path.endswith("/hub/status"):
            status = api_status(self.hub)
            return route.fulfill(status=404, body="", headers=CORS) if self.mode == "old" else reply(status)
        if url.path.endswith("/event-types"):
            return route.fulfill(status=404, body="", headers=CORS) if self.mode == "old" else reply({"types": TYPES})
        parts = url.path.split("/api/v1/nodes")[-1].strip("/").split("/")
        if parts == [""]:
            return reply({"nodes": self.nodes} if self.mode == "old" else
                         {"nodes": self.nodes, "hub_version": "9.8.7", "hub": self.hub})
        name, what = parts[0], parts[-1]
        now = int(time.time() * 1000)
        if what == "latest":
            rows = [] if name in ("node-empty", "sim") else [
                {"sensor_id": "soil-1", "point": "soil-1", "kind": k, "value": value(k, T0), "unit": unit,
                 "quality": "uncalibrated", "received_at": iso(T0), "age_seconds": (now - T0) / 1000}
                for k, (unit, _) in KINDS.items()]
            return reply({"node_id": name, "measurements": rows})
        if "annotations" in parts:
            return self.write(route, name, parts, query, reply)
        if what == "timeline":
            if self.mode == "old":
                return route.fulfill(status=404, body="", headers=CORS)
            return reply({"as_of": iso(now), "start": "", "end": "", "watering_detector": "on", "truncated": False,
                          "items": [describe(i) for i in self.items] if name == "node-a" else []})
        self.queries.append((name, "events" if "timeline" in parts else what, query))
        if "minutes" in query:
            end = now
            start = end - int(query["minutes"]) * MIN
        else:
            start, end = utc_ms(query["start"]), utc_ms(query["end"])
        if what == "export":
            if self.mode == "no-export":
                return reply({"error": {"code": "storage_error", "message": "series query failed", "details": {}}}, 500)
            return route.fulfill(status=200, body="received_at,value\r\n", content_type="text/csv", headers=CORS)
        if what == "history":
            rows = [{"sensor_id": "soil-1", "point": "soil-1", "kind": k, "value": value(k, t), "unit": unit,
                     "quality": "uncalibrated", "received_at": iso(t), "calibration_ref": None, "origin": "live"}
                    for t in range(max(start, T0 - 60 * MIN) // 10_000 * 10_000 + 10_000, T0 + 1, 10_000)
                    for k, (unit, _) in KINDS.items()]
            return reply({"as_of": iso(now), "interval_seconds": 10, "stale_after_seconds": 900,
                          "truncated": False, "measurements": rows})
        if self.mode == "old":
            return route.fulfill(status=404, body="", headers=CORS)
        if name == self.slow_node:
            time.sleep(1.5)
        reply(self.series(name, start, end, now))

    def rename(self, route, path, body):
        self.renames.append((path, body))
        name = body["name"].strip() or None
        if len(name or "") > 60 or "bad" in (name or ""):
            return route.fulfill(status=422, headers=CORS, json={"error": {
                "code": "invalid_name", "message": "Name cannot contain control characters", "details": {}}})
        parts = path.split("/api/v1/")[1].split("/")
        if parts == ["hub"]:
            self.hub["name"] = name
            return route.fulfill(status=200, headers=CORS, json=self.hub)
        node = next(d for d in self.nodes if d["node_id"] == parts[1])
        owner = node if len(parts) == 2 else next(c for c in node["capabilities"] if c["id"] == parts[3])
        owner["name"] = name
        route.fulfill(status=200, headers=CORS, json=node)

    def write(self, route, node, parts, query, reply):
        method = route.request.method
        if method == "OPTIONS":
            return route.fulfill(status=204, headers=CORS)
        body = json.loads(route.request.post_data or "null")
        self.writes.append((method, node, body or query))
        if self.mode == "conflict":
            return reply({"error": {"code": "revision_conflict", "message": "this event was changed in the meantime",
                                    "details": {}}}, 409)
        if method == "POST":
            start = utc_ms(body["start"])
            kind = body["type"]
            self.items.append(item(body["id"], kind if kind == "external_watering" else "other", kind, "user",
                                   "user_reported", start, end=body["end"] and utc_ms(body["end"]),
                                   uncertainty_ms=body["uncertainty_seconds"] * 1000 or None,
                                   volume_ml=body["volume_ml"], note=body["note"], sensor_id=body["sensor_id"],
                                   point=body["point"], details=body["details"]))
            return reply(describe(self.items[-1]), 201)
        row = next(i for i in self.items if i["id"] == parts[-1])
        if method == "DELETE":
            assert query == {"revision": str(row["revision"])}
            self.items.remove(row)
            return route.fulfill(status=204, headers=CORS)
        assert body["revision"] == row["revision"]
        row["revision"] += 1
        if body["type"] == "suspected_watering":
            row |= {"category": body["type"], "type": body["type"], "volume_ml": None,
                    "verification": "dismissed" if body["dismissed"] else "suspected"}
        else:
            row |= {"category": body["type"], "type": body["type"], "volume_ml": body["volume_ml"], "note": body["note"],
                    "start": body["start"], "verification": "user_confirmed" if row["reviewable"] else "user_reported"}
        reply(describe(row))

    def series(self, name, start, end, now):
        step = max(10_000, (end - start) // 600 // 10_000 * 10_000)
        streams = []
        for kind in KINDS if name.startswith("node-") and name != "node-empty" else ():
            points, broken = [], None
            for t in range((start // step + 1) * step, min(end, T0) + 1, step):
                if step == 10_000 and SILENCE[0] < t < SILENCE[1]:
                    broken = "silence"
                    continue
                if step == 10_000 and FAULT[0] <= t < FAULT[1]:
                    broken = "excluded"
                    continue
                p = {"t": t, "v": value(kind, t), "s": 0}
                if step > 10_000:
                    p |= {"last": t + step - 10_000, "min": p["v"] - 1, "max": p["v"] + 1, "n": step // 10_000}
                if broken and points:
                    p["gap"] = broken
                broken = None
                points.append(p)
            values = [p["v"] for p in points]
            streams.append({
                "sensor_id": "soil-1", "point": "soil-1", "kind": kind, "points": points,
                "stats": values and {"count": len(values), "min": min(values), "max": max(values),
                                     "avg": sum(values) / len(values)} or None,
                "scales": [{"quality": "uncalibrated", "calibration_ref": None}], "excluded": {"fault": 18},
                "faults": [{"start": FAULT[0], "end": FAULT[1] - 10_000, "n": 18}],
                "suspects": [{"start": T0 - 5 * MIN, "end": T0 - 4 * MIN, "n": 7}],
                "newest": {"t": T0, "origin": "live", "calibration_ref": None}})
        events = [{"t": SILENCE[0], "kind": "offline", "severity": "warning", "detail": {"reason": "connection_lost"},
                   "type": "offline", "category": "connectivity", "icon": "disconnected"},
                  {"t": SILENCE[1], "kind": "boot", "severity": "info", "detail": None,
                   "type": "boot", "category": "node_lifecycle", "icon": "power"},
                  {"t": SILENCE[1] + 200, "kind": "node_restart", "severity": "info", "detail": {"reason": "cold_boot"},
                   "type": "node_restart", "category": "node_lifecycle", "icon": "restart"},
                  {"t": SILENCE[1] + 400, "kind": "some_future_kind", "severity": "info", "detail": None,
                   "type": None, "category": "other", "icon": None},
                  {"t": SILENCE[1] + 600, "kind": "online", "severity": "info", "detail": None,
                   "type": "online", "category": "connectivity", "icon": "connected"},
                  {"t": SILENCE[1] + 900, "kind": "node.reconciled", "severity": "info", "detail": {"events": 2},
                   "type": "node.reconciled", "category": "recovery", "icon": "reconciled"}]
        if self.mode == "old":
            events = [{k: v for k, v in e.items() if k not in ("type", "category", "icon")} for e in events]
        return {"as_of": iso(now), "start": iso(start), "end": iso(end), "bucket_seconds": step // 1000,
                "interval_seconds": 10, "stale_after_seconds": 900, "streams": streams,
                "events": {"items": [e for e in events if start <= e["t"] <= end], "complete_from": None},
                "complete_from": self.complete_from, "first_sample_at": iso(T0 - 400 * DAY), "coarser": self.coarser}


def settle(page):
    expect(page.locator(".charts:not(.loading)")).to_be_attached(timeout=15000)


def click(page, name):
    page.get_by_role("button", name=name, exact=True).click()
    settle(page)


def open_page(page, url):
    page.goto(url)
    expect(page.locator("path.line[d^=M]")).to_have_count(3, timeout=20000)
    settle(page)


def pressed(page):
    return page.locator(".presets button[aria-pressed=true]").all_inner_texts()


def background(page):
    return page.evaluate("getComputedStyle(document.documentElement).backgroundColor")


def check_ranges(page, hub):
    for minutes, name in ((15, "15 minutes"), (60, "1 hour"), (360, "6 hours"), (720, "12 hours"), (1440, "24 hours"),
                          (4320, "3 days"), (10080, "7 days"), (43200, "30 days"), (525600, "1 year")):
        click(page, name)
        assert hub.queries[-1] == ("node-a", "series", {"minutes": str(minutes)}), hub.queries[-1]
        expect(page.locator("path.line[d^=M]")).to_have_count(3)
        assert len(pressed(page)) == 1
    # Long ranges are averages of everything, so there is nothing to warn about.
    expect(page.locator(".banner")).to_have_count(0)
    expect(page.locator(".coverage")).to_be_empty()
    click(page, "30 days")
    hub.coarser = [{"from": T0 - 30 * DAY, "to": T0 - 20 * DAY, "seconds": 900}]
    hub.complete_from = iso(T0 - 25 * DAY)
    click(page, "7 days")
    expect(page.locator(".banner")).to_contain_text("Partial history. Data before")
    expect(page.locator(".coverage")).to_contain_text("only 15 min averages with minimum and maximum are stored")
    hub.coarser, hub.complete_from = [], None
    click(page, "30 days")
    expect(page.locator(".banner")).to_have_count(0)
    # Reduced points show their spread and the range survives a Node change.
    expect(page.locator("path.band[d^=M]")).to_have_count(3)
    page.select_option("#node", "node-b")
    settle(page)
    assert hub.queries[-1] == ("node-b", "series", {"minutes": "43200"}) and pressed(page) == ["30d"]
    page.select_option("#node", "node-a")
    click(page, "1 hour")


def check_gaps(page):
    chart = page.locator(".chart").first
    expect(chart.locator(".fault")).to_have_count(1)
    expect(chart.locator(".suspect")).to_have_count(1)
    assert chart.locator(".gap").count() >= 1
    dashed = chart.locator("path.interpolated")
    assert dashed.get_attribute("d").count("M") == 1
    expect(dashed).to_have_css("stroke-dasharray", "5px, 4px")
    # One line section each before, between and after the two interruptions.
    assert chart.locator("path.line").get_attribute("d").count("M") == 3
    # Four Node events, a pump run and a suspicion. The boot row repeats the
    # restart, and unknown kinds are not invented. On each chart the Node
    # events of the outage are one marker: three charts, three markers each.
    expect(page.locator("#events li")).to_have_count(6)
    expect(page.locator(".marker")).to_have_count(9)
    expect(page.locator(".marker.episode")).to_have_count(3)
    expect(page.locator("#events")).to_contain_text("Disconnected")
    expect(chart).to_contain_text("Uncalibrated")
    expect(chart).to_contain_text("Samples not plotted: 18 sensor faults")


def check_node_events(page, url):
    """Node events have their own categories, a group chip and one marker per outage."""
    episode = page.locator(".chart").first.locator(".marker.episode")
    expect(episode).to_have_count(1)
    expect(episode).to_have_class(re.compile(r"\bnode_lifecycle\b"))
    episode.hover()
    tip = page.locator(".event-tip")
    expect(tip).to_contain_text("Restart")
    expect(tip).to_contain_text("Offline for 6 min")
    expect(tip).to_contain_text("Restart reason: power-on, reset or restart")
    expect(tip).to_contain_text("2 buffered events reconciled")
    expect(tip).to_contain_text("Click to list every event")
    # A click pins the full list: each event with its own time, none merged away.
    episode.click()
    expect(episode).to_have_attribute("aria-expanded", "true")
    pinned = page.locator(".event-tip.pinned")
    expect(pinned.locator(".member")).to_have_count(4)
    for name in ("Disconnected", "Restarted", "Connected", "Reconciled"):
        expect(pinned).to_contain_text(name)
    page.mouse.move(5, 5)
    expect(pinned).to_be_visible()
    episode.click()
    expect(page.locator(".event-tip.pinned")).to_have_count(0)
    # The list keeps every record and says why the Node restarted.
    expect(page.locator("#events")).to_contain_text("Restart reason: power-on, reset or restart")
    expect(page.locator("#events")).to_contain_text("Offline for 6 min")

    # Groups toggle their categories; each category still has its own chip.
    for group, name in (("watering", "Watering"), ("node", "Node")):
        expect(page.locator(f".chip-group.{group} .chip.group")).to_contain_text(name)
    expect(page.locator(".chip-group.node .chip.sub")).to_have_count(3)
    # Only a group has a tick box, so it does not look like one more category.
    expect(page.locator(".chip.group > .tick")).to_have_count(2)
    expect(page.locator(".tick")).to_have_count(2)
    node = page.locator(".chip-group.node .chip.group")
    node.click()
    expect(node).to_have_attribute("aria-pressed", "false")
    expect(page.locator(".marker.episode")).to_have_count(0)
    expect(page.locator("#events li")).to_have_count(2)
    page.locator(".chip.sub.connectivity").click()
    expect(node).to_have_attribute("aria-pressed", "mixed")
    # Remembered per category, as before.
    open_page(page, url)
    expect(node).to_have_attribute("aria-pressed", "mixed")
    node.click()
    expect(node).to_have_attribute("aria-pressed", "true")
    expect(page.locator(".marker.episode")).to_have_count(3)


def window_of(page, hub):
    """The exact window of the last response, from the shared time axis."""
    query = hub.queries[-1][2]
    if "start" in query:
        return utc_ms(query["start"]), utc_ms(query["end"])
    end = int(time.time() * 1000)
    return end - int(query["minutes"]) * MIN, end


def plot_box(page, n=0):
    plot = page.locator(".plot").nth(n)
    plot.scroll_into_view_if_needed()
    return plot.bounding_box()


def check_hover(page, hub):
    start, end = window_of(page, hub)
    box = plot_box(page)
    page.mouse.move(box["x"] + box["width"] * .9, box["y"] + 80)
    expect(page.locator(".tooltip")).to_have_count(3)
    assert len(set(page.locator(".crosshair").evaluate_all("all => all.map(e => e.style.left)"))) == 1
    text = page.locator(".tooltip").first.inner_text()
    shown = float(re.match(r"([\d.]+) %", text)[1])
    clock = re.search(r"(\d\d):(\d\d):(\d\d)", text)
    at = end - (end - start) // 10
    near = [t for t in range(at // 10_000 * 10_000 - 20_000, at + 30_000, 10_000)
            if time.strftime("%H:%M:%S", time.localtime(t / 1000)) == clock[0]]
    assert len(near) == 1 and value("soil_moisture", near[0]) == shown, (text, near)
    x = box["x"] + box["width"] * (SILENCE[0] + 3 * MIN - start) / (end - start)
    page.mouse.move(x, box["y"] + 80)
    expect(page.locator(".tooltip").first).to_contain_text("Estimated (interpolated)")
    expect(page.locator(".dot.interpolated")).to_have_count(3)
    shown = float(page.locator(".tooltip strong").first.inner_text().split()[0])
    midpoint = sum(value("soil_moisture", t) for t in SILENCE) / 2
    assert abs(shown - midpoint) < .05
    x = box["x"] + box["width"] * (FAULT[0] + MIN - start) / (end - start)
    page.mouse.move(x, box["y"] + 80)
    expect(page.locator(".tooltip").first).to_contain_text("No valid sample")
    page.mouse.move(5, 5)
    expect(page.locator(".tooltip")).to_have_count(0)


def check_zoom(page, hub):
    start, end = window_of(page, hub)
    box = plot_box(page, 1)
    at = lambda share: box["x"] + box["width"] * share
    page.mouse.move(at(.8), box["y"] + 50)
    page.mouse.down()
    page.mouse.move(at(.75), box["y"] + 50)
    expect(page.locator(".selection")).to_have_count(3)
    page.mouse.move(at(.6), box["y"] + 50)
    page.mouse.up()
    settle(page)
    a, b = window_of(page, hub)
    for got, share in ((a, .6), (b, .8)):
        assert abs(got - (start + (end - start) * share)) < 30_000, (got, share)
    click(page, "Reset zoom")
    assert hub.queries[-1][2] == {"minutes": "60"}
    # Measured again: the click may have scrolled the page in a short window.
    box = plot_box(page, 1)
    # A click is not a zoom, and a fixed range leads back to live data.
    count = len(hub.queries)
    page.mouse.click(at(.5), box["y"] + 50)
    assert len(hub.queries) == count
    page.mouse.move(at(.2), box["y"] + 50)
    page.mouse.down()
    page.mouse.move(at(.4), box["y"] + 50, steps=3)
    page.mouse.up()
    click(page, "Return to live")
    assert hub.queries[-1][2] == {"minutes": "60"} and pressed(page) == ["1h"]
    page.mouse.move(5, 5)


def check_keyboard(page, hub):
    plot = page.locator(".plot").first
    plot.focus()
    page.keyboard.press("End")
    expect(page.locator("[aria-live=polite]")).to_contain_text(f"Moisture % {value('soil_moisture', T0):g}, ")
    page.keyboard.press("ArrowLeft")
    expect(page.locator(".tooltip").first).to_contain_text(f"{value('soil_moisture', T0 - 10_000):g} %")
    page.keyboard.press("Space")
    for _ in range(3):
        page.keyboard.press("Shift+ArrowLeft")
    page.keyboard.press("Enter")
    settle(page)
    a, b = window_of(page, hub)
    assert (a, b) == (T0 - 310_000, T0 - 10_000), (iso(a), iso(b))
    expect(plot).to_be_focused()
    page.keyboard.press("Escape")
    settle(page)
    assert hub.queries[-1][2] == {"minutes": "60"}
    page.keyboard.press("+")
    settle(page)
    a, b = window_of(page, hub)
    assert abs((b - a) - 30 * MIN) < 1000
    page.keyboard.press("Escape")
    settle(page)
    plot.blur()


def check_saved_range(page, hub):
    def reload_with(query):
        hub.queries.clear()
        page.reload()
        settle(page)
        assert hub.queries[0] == ("node-a", "series", query), hub.queries

    for bad in ("not JSON", '{"minutes":45}', '{"minutes":60,"custom":[42,1]}',
                '{"minutes":60,"custom":[0,9223372036854775807]}'):
        page.evaluate("value => localStorage.setItem('rhizo-ui-range', value)", bad)
        reload_with({"minutes": "60"})

    click(page, "7 days")
    page.locator(".plot").first.press("+")
    settle(page)
    assert "start" in hub.queries[-1][2]
    reload_with({"minutes": "10080"})
    assert pressed(page) == ["7d"]
    prefer(page, "zone", "utc")
    page.get_by_role("button", name="Custom").click()
    page.get_by_label("From").fill("2025-03-02T10:00")
    page.get_by_label("To", exact=True).fill("2025-03-03T11:30")
    click(page, "Apply")
    prefer(page, "zone", "local")
    reload_with({"start": "2025-03-02T10:00:00.000Z", "end": "2025-03-03T11:30:00.000Z"})
    assert pressed(page) == ["Custom"]
    click(page, "Return to live")
    assert pressed(page) == ["7d"]
    click(page, "1 hour")


def check_custom(page, hub):
    prefer(page, "zone", "utc")
    page.get_by_role("button", name="Custom").click()
    page.get_by_label("From").fill("2026-03-02T10:00")
    page.get_by_label("To", exact=True).fill("2026-03-02T09:00")
    page.get_by_role("button", name="Apply").click()
    expect(page.get_by_role("alert")).to_have_text("The end must be after the start.")
    page.get_by_label("To", exact=True).fill("2026-03-09T10:00")
    page.get_by_role("button", name="Apply").click()
    settle(page)
    assert hub.queries[-1][2] == {"start": "2026-03-02T10:00:00.000Z", "end": "2026-03-09T10:00:00.000Z"}
    year = "" if dt.datetime.now(dt.UTC).year == 2026 else " 2026"
    expect(page.locator(".shown")).to_have_text(f"Mar 2{year}, 10:00:00 to Mar 9{year}, 10:00:00")
    assert page.locator(".x-axis").first.locator("span").first.inner_text() == "Mar 4"
    prefer(page, "zone", "local")
    expect(page.locator(".shown")).to_contain_text(
        time.strftime("%H:%M:%S", time.localtime(utc_ms("2026-03-02T10:00:00+00:00") / 1000)))
    click(page, "Return to live")


def on_settings(page, use):
    """Language, zone, refresh and theme live on the settings page only."""
    back = page.evaluate("location.hash")
    page.evaluate("location.hash = '#/settings'")
    expect(page.locator("#language")).to_be_visible()
    result = use()
    page.evaluate("hash => { location.hash = hash || '#/' }", back)
    expect(page.locator("#language")).to_have_count(0)
    settle(page)
    return result


def prefer(page, name, value):
    on_settings(page, lambda: page.select_option(f"#{name}", value))


def preferred(page, name):
    return on_settings(page, lambda: page.locator(f"#{name}").input_value())


def check_settings(page, url):
    page.emulate_media(color_scheme="light")
    light = background(page)
    page.emulate_media(color_scheme="dark")
    dark = background(page)
    assert light != dark
    prefer(page, "theme", "light")
    assert background(page) == light
    offset = page.locator("#show-offset")
    expect(page.locator(".contact")).not_to_contain_text("UTC")
    on_settings(page, lambda: expect(offset).not_to_be_checked())
    on_settings(page, offset.check)
    expect(page.locator(".contact")).to_contain_text(" UTC")
    prefer(page, "zone", "utc")
    open_page(page, url)
    assert background(page) == light, "a saved theme overrides the OS after a reload"
    assert preferred(page, "zone") == "utc"
    expect(page.locator(".card").first).to_contain_text(" UTC")
    on_settings(page, offset.uncheck)
    expect(page.locator(".card").first).not_to_contain_text("UTC")
    assert preferred(page, "zone") == "utc"
    page.emulate_media(color_scheme="light")
    prefer(page, "theme", "dark")
    assert background(page) == dark
    prefer(page, "theme", "system")
    assert background(page) == light
    prefer(page, "zone", "local")


def row(page, text):
    return page.locator("#events li").filter(has_text=text)


def check_events(page, hub, url):
    click(page, "1 hour")
    # The pump's own record: shown as an interval, and not editable.
    pump = row(page, "Automatic watering")
    expect(pump).to_contain_text("18 s long · 38 of 40 mL")
    expect(pump).to_contain_text("Hub automation · Confirmed by the Node")
    assert pump.locator(".actions button").count() == 0
    expect(page.locator(".plot .span.automatic_watering")).to_have_count(3)
    marker = page.locator(".marker.automatic_watering").first
    marker.scroll_into_view_if_needed()
    marker.hover()
    expect(page.locator(".event-tip")).to_contain_text("Confirmed by the Node")
    marker.click()
    expect(pump).to_have_class(re.compile("picked"))
    page.mouse.move(5, 5)

    # Record watering in a short silence. Even a hidden event blocks the estimate.
    start, end = window_of(page, hub)
    box = plot_box(page)
    segments = page.locator("path.interpolated[d^=M]")
    expect(segments).to_have_count(3)
    at_gap = SILENCE[0] + 3 * MIN
    page.mouse.click(box["x"] + box["width"] * (at_gap - start) / (end - start), box["y"] + 90)
    add = page.locator(".pin")
    clock = add.inner_text().split()[-1]
    add.click()
    form = page.locator("dialog.event-form")
    at = form.locator("[name=start]").input_value()
    # Browsers leave out seconds that are zero.
    assert (at + ":00" if at.count(":") == 1 else at).endswith(clock), (at, clock)
    form.locator("[name=volume]").fill("250")
    form.locator("[name=duration]").fill("1,5")
    form.locator("[name=precision]").select_option("1800")
    form.locator("[name=sensor]").select_option(label="soil-1 / soil-1")
    form.locator("[name=note]").fill("watering can")
    form.get_by_role("button", name="Save").click()
    expect(form).to_have_count(0)
    method, node, body = hub.writes[-1]
    assert (method, node, body["type"], body["volume_ml"]) == ("POST", "node-a", "external_watering", 250)
    assert abs(utc_ms(body["start"]) - at_gap) < 20_000
    assert utc_ms(body["end"]) - utc_ms(body["start"]) == 90_000
    assert (body["uncertainty_seconds"], body["sensor_id"], body["note"]) == (1800, "soil-1", "watering can")
    assert re.fullmatch(r"[0-9a-f-]{36}", body["id"]) and "origin" not in body and "verification" not in body
    own = row(page, "watering can")
    expect(own).to_contain_text("± 30 min")
    expect(own).to_contain_text("User · Reported by you")
    expect(page.locator(".plot .span.vague.external_watering")).to_have_count(3)
    expect(segments).to_have_count(0)
    external = page.locator(".chip.sub.external_watering")
    external.click()
    expect(page.locator(".plot .span.vague.external_watering")).to_have_count(0)
    expect(segments).to_have_count(0)
    external.click()

    # Edit, with a conflict that keeps the form and its text, then delete.
    own.get_by_role("button", name="Edit").click()
    form.locator("[name=volume]").fill("-3")
    form.get_by_role("button", name="Save").click()
    expect(form.get_by_role("alert")).to_have_text("The amount must be a number above 0.")
    form.locator("[name=volume]").fill("300")
    hub.mode = "conflict"
    form.get_by_role("button", name="Save").click()
    expect(form.get_by_role("alert")).to_contain_text("changed in the meantime")
    hub.mode = "ok"
    form.get_by_role("button", name="Save").click()
    expect(form).to_have_count(0)
    edited = hub.writes[-1][2]
    assert edited["start"] == body["start"], "an untouched time keeps its milliseconds"
    expect(own).to_contain_text("300 mL")
    own.get_by_role("button", name="Edit").click()
    form.get_by_role("button", name="Delete").click()
    assert hub.writes[-1][0] == "PUT", "the first click only asks"
    form.get_by_role("button", name="Really delete?").click()
    expect(own).to_have_count(0)
    expect(segments).to_have_count(3)

    # A backdated event, typed in UTC, outside the range shown.
    prefer(page, "zone", "utc")
    page.get_by_role("button", name="Add event", exact=True).click()
    expect(form).to_contain_text("Time (UTC)")
    form.locator("[name=type]").select_option("soil_changed")
    expect(form.locator("[name=volume]")).to_have_count(0)
    form.locator("[name=start]").fill("2099-01-01T00:00:00")
    form.get_by_role("button", name="Save").click()
    expect(form.get_by_role("alert")).to_have_text("The time is in the future.")
    form.locator("[name=start]").fill("2026-03-02T10:15:30")
    form.get_by_role("button", name="Save").click()
    expect(form).to_have_count(0)
    assert hub.writes[-1][2]["start"] == "2026-03-02T10:15:30.000Z"
    prefer(page, "zone", "local")
    hub.items.pop()

    # Types, names and details come from Hub. Unknown categories still work.
    page.get_by_role("button", name="Add event", exact=True).click()
    labels = form.locator("[name=type] option").all_inner_texts()
    assert labels == [k["label"] for k in TYPES if k["recordable"]], labels
    form.locator("[name=type]").select_option("storm")
    form.locator("[name='details.wind_kmh']").fill("fast")
    form.get_by_role("button", name="Save").click()
    expect(form.get_by_role("alert")).to_have_text("Wind must be a number.")
    form.locator("[name='details.wind_kmh']").fill("85,5")
    form.locator("[name='details.hail']").select_option("yes")
    form.get_by_role("button", name="Save").click()
    expect(form).to_have_count(0)
    assert hub.writes[-1][2]["details"] == {"wind_kmh": 85.5, "hail": "yes"}
    storm = row(page, "Storm")
    expect(storm).to_contain_text("hail: yes, wind_kmh: 85.5")
    expect(page.locator(".marker.weather")).to_have_count(3)
    storm.get_by_role("button", name="Edit").click()
    expect(form.locator("[name='details.wind_kmh']")).to_have_value("85.5")
    expect(form.locator("[name='details.hail']")).to_have_value("yes")
    page.keyboard.press("Escape")
    hub.items.pop()
    for kind, details in (("plant_moved", {"to_location": "balcony"}), ("meteor", None)):
        page.get_by_role("button", name="Add event", exact=True).click()
        form.locator("[name=type]").select_option(kind)
        if details:
            form.locator("[name='details.to_location']").fill("balcony")
        form.get_by_role("button", name="Save").click()
        expect(form).to_have_count(0)
        assert hub.writes[-1][2]["type"] == kind and hub.writes[-1][2]["details"] == details
        expect(row(page, "Plant moved" if details else "Meteor shower")).to_have_count(1)
        hub.items.pop()

    # Escape leaves the form without saving.
    count = len(hub.writes)
    page.locator(".plot").first.focus()
    page.keyboard.press("End")
    page.keyboard.press("a")
    expect(form).to_be_visible()
    page.keyboard.press("Escape")
    expect(form).to_have_count(0)
    assert len(hub.writes) == count

    # A suspicion stays one until it is classified, and that can be undone.
    guess = row(page, "Moisture went from 17.2 to 21.0")
    expect(guess).to_contain_text("Suspected, not confirmed")
    guess.get_by_role("button", name="Classify").click()
    form.locator("[name=volume]").fill("200")
    form.get_by_role("button", name="Save").click()
    expect(guess).to_contain_text("Manual external watering")
    expect(guess).to_contain_text("Moisture detector · Confirmed by you")
    guess.get_by_role("button", name="Undo").click()
    expect(guess).to_contain_text("Suspected, not confirmed")
    guess.get_by_role("button", name="Dismiss").click()
    expect(guess).to_have_count(0)
    page.get_by_role("button", name="Dismissed 1").click()
    expect(guess).to_contain_text("Dismissed")
    page.get_by_role("button", name="Dismissed 1").click()
    expect(guess).to_have_count(0)

    # Filters act on every chart and the list, and are remembered.
    chip = page.locator(".chip.automatic_watering")
    chip.click()
    expect(page.locator(".marker.automatic_watering")).to_have_count(0)
    expect(pump).to_have_count(0)
    open_page(page, url)
    expect(chip).to_have_attribute("aria-pressed", "false")
    chip.click()
    expect(page.locator(".marker.automatic_watering")).to_have_count(3)

    # A long range merges what would overlap, and other Nodes have their own.
    click(page, "30 days")
    expect(page.locator(".chart").first.locator(".marker")).to_have_count(1)
    # The outage's four Node events, the pump run and the suspicion, less the
    # boot row that repeats the restart.
    expect(page.locator(".marker small").first).to_have_text("5")
    page.select_option("#node", "node-b")
    expect(page.locator("#events")).not_to_contain_text("Automatic watering")
    page.select_option("#node", "node-a")
    click(page, "1 hour")


def check_export(page, hub, saves_files):
    if saves_files:
        with page.expect_download() as caught:
            page.get_by_role("button", name="Export CSV").click()
        assert re.fullmatch(r"rhizo-node-a-\d{8}T\d{6}Z-\d{8}T\d{6}Z\.csv", caught.value.suggested_filename)
        name, what, query = hub.queries[-1]
        assert (name, what) == ("node-a", "export") and utc_ms(query["end"]) - utc_ms(query["start"]) == 60 * MIN
        with page.expect_download() as caught:
            page.get_by_role("button", name="Export events").click()
        assert caught.value.suggested_filename.startswith("rhizo-events-node-a-")
        assert hub.queries[-1][1] == "events"
    hub.mode = "no-export"
    page.locator(".export:enabled").click(timeout=70000)
    expect(page.get_by_role("alert")).to_have_text("Export failed · Hub: series query failed")
    hub.mode = "ok"


def check_refresh(page, hub, url):
    assert preferred(page, "refresh") == "10"
    prefer(page, "refresh", "5")
    # The first refresh may still follow the old schedule. Time the ones after it.
    count = lambda: sum(q[1] == "series" for q in hub.queries)
    seen, start = [count()], time.time()
    while len(seen) < 4:
        page.wait_for_timeout(100)
        if count() > seen[-1]:
            seen.append(count())
            start = (start, time.time())[1] if len(seen) == 3 else start
        assert time.time() - start < 25, "refreshes at 5 s"
    assert time.time() - start < 7.5, f"{time.time() - start:.1f} s between refreshes"
    open_page(page, url)
    assert preferred(page, "refresh") == "5"
    prefer(page, "refresh", "10")
    page.locator("summary", has_text="Storage").click()
    expect(page.locator("#storage")).to_contain_text("Low disk space")
    expect(page.locator("#storage")).to_contain_text("25,920 rows, about 13.7 MB a day")
    expect(page.locator("#storage")).to_contain_text("about 2.5 GB")


def check_nodes(page, hub):
    page.select_option("#node", "node-empty")
    expect(page.locator(".empty")).to_have_count(3)
    page.select_option("#node", "sim")
    settle(page)
    expect(page.locator(".status")).to_contain_text("Offline")
    expect(page.locator(".status")).to_contain_text("Simulated")
    expect(page.locator(".card")).to_have_count(3)
    expect(page.locator(".card").nth(2)).to_contain_text("no such sensor")
    # A late answer for one Node must not replace the next one's data.
    hub.slow_node = "node-b"
    page.select_option("#node", "node-b")
    page.select_option("#node", "node-empty")
    page.wait_for_timeout(2500)
    expect(page.locator(".empty")).to_have_count(3)
    hub.slow_node = None
    page.select_option("#node", "node-a")
    expect(page.locator("path.line[d^=M]")).to_have_count(3)
    expect(page.locator(".status")).to_contain_text("Real sensor")


def check_names(page, hub):
    """A name is shown beside the id, and the hardware pages are one click away."""
    hub.nodes[0]["name"] = "Kitchen"
    hub.nodes[0]["capabilities"] = [{"id": "soil-1", "name": "Basil", "class": "sensor", "point": "soil-1",
                                        "kinds": ["soil_moisture"]}]
    expect(page.locator("#node option").first).to_contain_text("Kitchen (node-a)", timeout=25000)
    expect(page.locator(".card").first).to_contain_text("Basil (soil-1)")
    expect(page.locator("a.details")).to_have_attribute("href", "#/hardware/nodes/node-a")
    # Editing and control live on the hardware pages (tests/hardware.sh).
    expect(page.locator(".names, .lights, #power")).to_have_count(0)


def check_reconnect(page, hub):
    hub.mode = "down"
    banner = page.get_by_role("status").first
    expect(banner).to_contain_text("Showing the last data received", timeout=25000)
    expect(page.locator("path.line[d^=M]")).to_have_count(3)
    hub.mode = "ok"
    expect(page.get_by_role("status")).to_have_count(0, timeout=25000)


def check_new_sensor(page, url):
    """A light sensor and a quantity the UI has never heard of get a card and a chart."""
    light = {"illuminance": ("lux", 35000), "uv_index": ("index", 5)}
    KINDS.update(light)
    try:
        page.goto(url)
        page.select_option("#node", "node-a")
        expect(page.locator(".chart")).to_have_count(5)
        for title, unit, number in (("Illuminance", "lx", "35"), ("uv_index", "index", re.compile("[5-8]"))):
            for panel in (".card", ".chart"):
                shown = page.locator(panel).filter(has=page.get_by_role("heading", name=re.compile(title)))
                expect(shown).to_have_count(1)
                expect(shown).to_contain_text(unit)
                expect(shown).to_contain_text(number)
        assert page.locator(".chart.q-light .line").get_attribute("d")
    finally:
        for kind in light:
            del KINDS[kind]
    open_page(page, url)
    expect(page.locator(".chart")).to_have_count(3)


def check_notification_drafts(page):
    # Hold the reply while the owner edits two of three credentials. Intercept
    # every notification request, including when running against a live UI.
    pending = []
    state = {"settings": {"revision": 7}, "configured": False, "smtp_password": True,
             "webhook_secret": False, "unusable_secrets": ["webhook_secret"]}

    def handle(route):
        path = urlparse(route.request.url).path
        if route.request.method == "OPTIONS":
            return route.fulfill(status=204, headers=CORS)
        if path.endswith("/notifications/settings"):
            if route.request.method == "POST":
                pending.append(route)
                return
            return route.fulfill(json=state, headers=CORS)
        return route.fulfill(json={"items": [], "unread": 0} if path.endswith("/notifications") else [],
                             headers=CORS)

    pattern = re.compile(r".*/api/v1/(alerts|notifications).*")
    page.route(pattern, handle)
    page.evaluate("location.hash = '#/notifications'")
    page.get_by_text("Delivery settings", exact=True).click()
    inputs = page.locator('input[type="password"]')
    expect(inputs).to_have_count(3)
    token, smtp, hook = inputs.all()
    save = page.get_by_role("button", name="Save", exact=True)
    token.fill("first-token")
    smtp.fill("first-password")
    hook.fill("first-webhook-secret")
    with page.expect_request(lambda r: r.method == "POST" and "/notifications/settings" in r.url):
        save.click()
    expect(save).to_be_disabled()
    token.fill("next-token")
    hook.fill("next-webhook-secret")
    first = pending.pop()
    assert first.request.post_data_json["token"] == "first-token"
    state["settings"]["revision"] = 8
    first.fulfill(json={"revision": 8}, headers=CORS)
    expect(save).to_be_enabled()
    expect(token).to_have_value("next-token")
    expect(smtp).to_have_value("")
    expect(hook).to_have_value("next-webhook-secret")

    smtp.fill("next-password")
    with page.expect_request(lambda r: r.method == "POST" and "/notifications/settings" in r.url):
        save.click()
    expect(save).to_be_disabled()
    second = pending.pop()
    body = second.request.post_data_json
    assert body["settings"]["revision"] == 8
    assert [body[k] for k in ("token", "smtp_password", "webhook_secret")] == [
        "next-token", "next-password", "next-webhook-secret"]
    second.fulfill(status=409, json={"error": {"code": "settings_changed", "message": "Conflict"}}, headers=CORS)
    expect(save).to_be_enabled()
    for field, key in zip((token, smtp, hook), ("token", "smtp_password", "webhook_secret")):
        expect(field).to_have_value(body[key])
    expect(page.locator("h2").filter(has_text="Telegram")).to_contain_text("Token missing")
    expect(page.locator("h3").filter(has_text="secret saved")).to_have_count(1)
    expect(page.locator("h3").filter(has_text="Secret is empty or unreadable")).to_have_count(1)
    page.evaluate("location.hash = '#/'")
    expect(inputs).to_have_count(0)
    page.unroute(pattern, handle)


def check_older_hub(page, hub, url):
    hub.mode = "old"
    open_page(page, url)
    assert [q[1] for q in hub.queries[-2:]] == ["series", "history"]
    for name, off in (("24 hours", False), ("3 days", True), ("30 days", True), ("Export CSV", True),
                      ("Export events", True)):
        assert page.get_by_role("button", name=name).is_disabled() == off, name
    assert page.get_by_role("button", name="Add event", exact=True).is_disabled()
    click(page, "15 minutes")
    assert hub.queries[-1][1:] == ("history", {"minutes": "15"})
    expect(page.locator("path.line[d^=M]")).to_have_count(3)
    hub.mode = "ok"


def run(page, url, saves_files):
    hub, errors = Hub(), []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.route(re.compile(r".*/(api/v1/(nodes|event-types|storage|hub)|health/live).*"), hub.handle)
    open_page(page, url)
    page.evaluate("location.hash = '#/settings'")
    system = page.locator(".system")
    expect(system).to_contain_text(re.compile(r"[0-9]+\.[0-9]+\.[0-9]+"))
    expect(system).to_contain_text("9.8.7")
    expect(page.locator(".top")).not_to_contain_text("9.8.7")
    open_page(page, url)
    assert page.locator("#node").input_value() == "node-a"
    for name, check in (
            ("ranges", lambda: check_ranges(page, hub)), ("gaps and events", lambda: check_gaps(page)),
            ("Node events", lambda: check_node_events(page, url)),
            ("hover", lambda: check_hover(page, hub)), ("zoom", lambda: check_zoom(page, hub)),
            ("keyboard", lambda: check_keyboard(page, hub)), ("saved range", lambda: check_saved_range(page, hub)),
            ("custom range", lambda: check_custom(page, hub)),
            ("events", lambda: check_events(page, hub, url)), ("settings", lambda: check_settings(page, url)), ("refresh and storage", lambda: check_refresh(page, hub, url)), ("nodes", lambda: check_nodes(page, hub)),
            ("names", lambda: check_names(page, hub)),
            ("reconnect", lambda: check_reconnect(page, hub)),
            ("export", lambda: check_export(page, hub, saves_files)),
            ("new sensor", lambda: check_new_sensor(page, url)),
            ("older Hub", lambda: check_older_hub(page, hub, url)),
            ("notification drafts", lambda: check_notification_drafts(page))):
        check()
        print("ok", name)
    assert not hub.unsafe, f"writes outside annotations: {hub.unsafe}"
    assert not errors, errors


if __name__ == "__main__":
    args = argparse.ArgumentParser()
    args.add_argument("--url", default="http://127.0.0.1:18081/")
    args.add_argument("--cdp", help="debugging address of a running WebView2 window")
    args = args.parse_args()
    with sync_playwright() as pl:
        if args.cdp:
            page = pl.chromium.connect_over_cdp(args.cdp).contexts[0].pages[0]
            run(page, page.url, saves_files=False)
            page.unroute_all(behavior="ignoreErrors")
        else:
            chrome = pl.chromium.launch(channel="chrome")
            run(chrome.new_page(locale="en-US", viewport={"width": 1280, "height": 1100}), args.url, saves_files=True)
            chrome.close()
