"""Hardware pages against a real Hub and simulated Nodes.

Started by hardware.sh, which runs the Hub, the broker and the Nodes in WSL and
does what this script asks for in lines that begin with "do: ".
"""
import argparse
import json
import re
import time
import urllib.error
import urllib.request
from pathlib import Path

from playwright.sync_api import expect, sync_playwright
import catalog

UI = "http://127.0.0.1:18082"
HUB = "http://127.0.0.1:18080"
SLOW = 30_000
expect.set_options(timeout=15_000)


def do(step):
    print("do:", step, flush=True)


def api(method, path, body=None):
    """Asks the Hub directly, as a program would. Used to set things up."""
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(f"{HUB}/api/v1{path}", data, {"Content-Type": "application/json"}, method=method)
    with urllib.request.urlopen(request, timeout=5) as answer:
        text = answer.read()
        return json.loads(text) if text else None


def wait(what, check, seconds=40):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if check():
                return
        except (urllib.error.URLError, ConnectionError, TimeoutError):
            pass
        time.sleep(0.3)
    raise AssertionError(f"timed out: {what}")


def step(text):
    print("ok", text, flush=True)


def drawing(name):
    return json.loads((Path(__file__).parent / "wiring" / f"{name}.json").read_text(encoding="utf-8"))


def send_drawing(node, name, components, change=None):
    """What the sync program sends after a drawing was saved."""
    data = drawing(name)
    data = data.get("drawing", data)
    if components:
        data["components"] = components
    if change:
        change(data)
        data["revision"] = "changed"
    api("PUT", f"/hardware/nodes/{node}/wiring", data)


def send_pictures():
    """The real pictures if Bench Wiring runs, else a plain box of the same type."""
    kinds = {p["type"] for n in ("node-579814", "node-demo") for p in drawing(n).get("drawing", drawing(n))["parts"].values()}
    for kind in sorted(kinds):
        try:
            with urllib.request.urlopen(f"http://localhost:8765/api/catalog/components/{kind}/picture", timeout=3) as answer:
                svg = answer.read().decode()
        except OSError:
            svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 150" width="200" height="150"><rect width="200" height="150" fill="#46a"/></svg>'
        api("PUT", f"/hardware/pictures/{kind}", {"svg": svg})


class Pages:
    def __init__(self, page, shots):
        self.page, self.shots = page, shots

    def go(self, path):
        self.page.goto(f"{UI}/#/{path}")

    def shot(self, name):
        self.page.wait_for_timeout(300)
        self.page.screenshot(path=str(self.shots / f"{name}.png"), full_page=True)

    def prefer(self, name, value):
        """The settings of this browser live on one page. Comes back afterwards."""
        back = self.page.evaluate("location.hash")
        self.go("settings")
        self.page.locator(f"#{name}").select_option(value)
        self.page.evaluate("hash => { location.hash = hash || '#/' }", back)

    def fits(self, name):
        wide = self.page.evaluate("document.documentElement.scrollWidth - innerWidth")
        assert wide <= 0, f"{name} is {wide} px too wide"

    def row(self, node):
        return self.page.locator(".list tbody tr").filter(has=self.page.locator(f"a[href$='/nodes/{node}']"))

    def fact(self, name, scope="main"):
        return self.page.locator(f"{scope} .facts div").filter(
            has=self.page.locator("dt", has_text=re.compile(f"^{re.escape(name)}$"))).locator("dd")

    def part(self, name):
        return self.page.locator(".components tbody tr").filter(has_text=name)


def empty(p):
    p.go("hardware")
    expect(p.fact("Status")).to_have_text("Working")
    expect(p.fact("MQTT broker")).to_have_text("Connected")
    expect(p.page.locator(".tile").first).to_have_text("0Registered")
    expect(p.fact("Firmware updates")).to_have_text("Not supported yet.")
    p.go("hardware/nodes")
    expect(p.page.get_by_text("No Node is registered yet")).to_be_visible()
    p.shot("01-no-nodes")
    step("a Hub without Nodes")


def registration(p):
    p.go("hardware/nodes")
    do("nodes")
    # The list is open while the Nodes appear.
    for node in ("node-soil", "node-demo", "node-pump", "node-old", "node-pico", "node-sleepy", "node-gone", "node-twins"):
        expect(p.row(node)).to_be_visible(timeout=SLOW)
    expect(p.row("node-soil")).to_contain_text("Espressif ESP32-C3-DevKitM-1")
    expect(p.row("node-pico")).to_contain_text("Pico 2 W")
    expect(p.row("node-old")).to_contain_text("not reported")
    expect(p.row("node-soil")).to_contain_text("Online")
    expect(p.row("node-pico")).to_contain_text("Faulted", timeout=SLOW)
    expect(p.row("node-pico")).to_contain_text("does not respond")
    expect(p.row("node-sleepy")).to_contain_text("Sleeping", timeout=SLOW)
    expect(p.row("node-sleepy")).to_contain_text("Next wake expected")
    do("gone")
    expect(p.row("node-gone")).to_contain_text("Offline", timeout=90_000)
    expect(p.row("node-gone")).to_contain_text("Not connected")
    p.shot("02-nodes")
    step("new Nodes appear; online, faulted, sleeping and offline ones are told apart")

    page = p.page
    page.get_by_role("searchbox").fill("pico")
    expect(page.locator(".list tbody tr")).to_have_count(1)
    page.get_by_role("searchbox").fill("nothing like this")
    expect(page.get_by_text("No Node matches these filters.")).to_be_visible()
    page.get_by_role("searchbox").fill("")
    page.locator(".filters select").nth(0).select_option("sleeping")
    expect(page.locator(".list tbody tr")).to_have_count(1)
    expect(p.row("node-sleepy")).to_be_visible()
    page.locator(".filters select").nth(0).select_option("")
    page.locator(".filters select").nth(1).select_option("pico2w")
    expect(page.locator(".list tbody tr")).to_have_count(1)
    page.locator(".filters select").nth(1).select_option("")
    page.locator(".filters select").nth(2).select_option("state")
    expect(page.locator(".list tbody tr").first).to_contain_text("node-pico")
    step("search, filters and order")


def diagrams(p):
    page = p.page
    # One level of the menu is about the devices, and only their pages show it.
    tabs = page.locator(".tabs").first.locator("a")
    p.go("")
    expect(tabs).to_have_text(["Telemetry", "Plants", "Devices", "Activity", "Settings"])
    expect(page.locator(".tabs.sub")).to_have_count(0)
    tabs.nth(2).click()
    below = page.locator(".tabs.sub a")
    expect(below).to_have_text(["Hub overview", "Nodes", "Diagram", "Hardware catalog", "Firmware"])
    expect(page.locator(".tabs.sub [aria-current]")).to_have_text("Hub overview")
    below.nth(2).click()
    expect(page.locator(".tabs [aria-current]")).to_have_text(["Devices", "Diagram"])
    expect(page.locator(".branches > li")).to_have_count(8)
    p.shot("20-diagram-all")

    # The real drawing under a simulated Node: the known probe is linked, the
    # unknown Component is not drawn, and the display is only drawn.
    stop_page = page.locator(".branches .node", has_text="node-soil")
    send_pictures()
    send_drawing("node-soil", "node-579814", {"soil-0": "SOIL1"})
    stop_page.click()
    box = page.locator(".topology .spot")
    expect(box).to_have_count(4)
    expect(box.filter(has_text="co2-0")).to_contain_text("not in the hardware catalog")
    expect(box.filter(has_text="soil-0").locator("img")).to_have_count(1)
    expect(box.filter(has_text="co2-0").locator("img")).to_have_count(0)
    placed = page.locator(".canvas .placed")
    expect(placed).to_have_count(5)
    expect(page.locator(".canvas .wire")).to_have_count(10)
    expect(page.locator(".canvas image")).to_have_count(5)
    expect(placed.filter(has_text="DFR0845")).to_contain_text("Part between")
    expect(placed.filter(has_text="SH1106")).to_contain_text("Only drawn")
    assert page.evaluate("[...document.querySelectorAll('.photo')].every(i => i.complete && i.naturalWidth > 0)")
    expect(page.locator(".contacts")).to_contain_text("IO18 (J3.13)")
    expect(page.locator(".wiring .note")).to_have_count(0)
    expect(page.locator(".wiring")).to_contain_text("Copied to the Hub")
    assert "Connection: RS485 Modbus" in box.filter(has_text="soil-0").get_attribute("title")
    line = page.locator(".compare tbody tr")
    expect(line.filter(has_text="soil-0")).to_contain_text("Working")
    expect(line.filter(has_text="soil-0")).not_to_have_class("differs")
    expect(line.filter(has_text="co2-0")).to_contain_text("Missing on the drawing")
    expect(line.filter(has_text="SH1106")).to_contain_text("Drawn, but not set up on the Node")
    expect(line.filter(has_text="SH1106").locator(".badge")).to_have_count(0)
    p.shot("21-diagram-wires")

    canvas = page.locator(".canvas svg")
    shown = page.locator(".zoom output")
    whole = shown.inner_text()
    before = canvas.bounding_box()
    page.get_by_role("button", name="Zoom in").click()
    page.get_by_role("button", name="Zoom in").click()
    expect(shown).not_to_have_text(whole)
    after, larger = canvas.bounding_box(), shown.inner_text()
    assert abs(after["width"] / before["width"] - 1.25 ** 2) < 0.03, (before, after)
    assert abs(after["width"] / after["height"] - before["width"] / before["height"]) < 0.02, "stretched"
    # A refresh does not undo the zoom.
    page.wait_for_timeout(6000)
    expect(shown).to_have_text(larger)
    page.locator(".zoom .fit").click()
    expect(shown).to_have_text(whole)

    # The wheel zooms at the pointer, the mouse drags, and a drag opens nothing.
    frame = page.locator(".canvas")
    page.locator(".viewer").scroll_into_view_if_needed()
    spot = frame.bounding_box()
    middle = (spot["x"] + spot["width"] / 2, spot["y"] + min(spot["height"], 300) / 2)
    page.mouse.move(*middle)
    for _ in range(4):
        page.mouse.wheel(0, -120)
    expect(shown).not_to_have_text(whole)
    left = frame.evaluate("e => e.scrollLeft")
    address = page.url
    page.mouse.down()
    page.mouse.move(middle[0] - 120, middle[1], steps=6)
    page.mouse.up()
    assert abs(frame.evaluate("e => e.scrollLeft") - left - 120) < 3
    assert page.url == address
    page.locator(".zoom .screen").click()
    expect(page.locator(".viewer.full")).to_be_visible()
    page.wait_for_timeout(500)
    big = page.locator(".viewer.full").bounding_box()
    assert big["width"] >= page.evaluate("innerWidth") - 1 and big["height"] >= page.evaluate("innerHeight") - 1, big
    page.screenshot(path=str(p.shots / "36-diagram-full.png"))
    page.locator(".zoom .screen").click()
    expect(page.locator(".viewer.full")).to_have_count(0)
    page.locator(".zoom .fit").click()

    # A saved drawing appears by itself. Another model in it is a fault of the
    # drawing or of the Node, and a lost source takes nothing away.
    send_drawing("node-soil", "node-579814", {"soil-0": "SOIL1"}, lambda d: d["parts"]["SOIL1"].update(type="sen0641"))
    expect(line.filter(has_text="soil-0")).to_contain_text("Another model is drawn")
    api("POST", "/hardware/nodes/node-soil/wiring/checked", {"problem": "drawing_missing"})
    expect(page.locator(".wiring .note")).to_contain_text("no longer has this drawing")
    expect(placed).to_have_count(5)
    placed.filter(has_text="soil-0").click()
    expect(page.locator("h2.page-title")).to_contain_text("soil-0")

    # Several kinds of Components, a pump among them.
    send_drawing("node-demo", "node-demo", None)
    p.go("hardware/nodes/node-demo/diagram")
    expect(placed).to_have_count(7)
    expect(placed.filter(has_text="pump-0")).to_have_class(re.compile("check"))
    expect(placed.filter(has_text="air-0")).to_have_class(re.compile("good"), timeout=SLOW)
    p.shot("33-diagram-demo")
    page.locator(".canvas").screenshot(path=str(p.shots / "34-diagram-demo-detail.png"))

    # Eight Components, six of them in the small one. The board is not the drawn one, so no wires.
    p.go("hardware/nodes/node-pump")
    small = page.locator(".topology.compact")
    expect(small.locator("li .spot")).to_have_count(6)
    expect(page.locator(".diagram")).to_contain_text("2 more")
    p.shot("19-node-small-diagram")
    send_drawing("node-pump", "node-579814", {"soil-0": "SOIL1"})
    page.get_by_role("link", name="Open the full diagram").click()
    expect(page.locator(".compare .differs").first).to_contain_text("Another board is drawn")
    expect(page.locator(".wiring .note")).to_contain_text("another board")
    pump = box.filter(has_text="pump-0")
    expect(pump.locator(".badge")).to_have_class(re.compile("check"))
    expect(box.filter(has_text="soil-0").locator(".badge")).to_have_class(re.compile("good"))
    colors = [box.filter(has_text=x).locator(".badge").evaluate("e => getComputedStyle(e).color") for x in ("pump-0", "soil-0")]
    assert colors[0] != colors[1], "a pump looks like a working sensor"
    # Each line ends at the middle of its box.
    off = page.evaluate("""() => ["left", "right"].flatMap(side => {
        const svg = document.querySelector(`.join.${side} svg`).getBoundingClientRect();
        const ends = [...document.querySelectorAll(`.join.${side} path`)].map(p => Number(p.getAttribute("d").split(",").pop()));
        return [...document.querySelectorAll(`ul.${side} .spot`)].map((s, i) => {
            const b = s.getBoundingClientRect();
            return Math.abs(b.top + b.height / 2 - (svg.top + svg.height * ends[i] / 100));
        });
    })""")
    assert len(off) == 8 and max(off) < 3, off
    p.shot("22-diagram-eight")

    # From one Node to the next, and back to its page.
    page.locator("#diagram-node").select_option("node-pico")
    expect(page.locator("h2.page-title")).to_contain_text("node-pico")
    expect(page.locator(".topology li .bad").first).to_contain_text("Not responding")
    expect(page.locator(".wiring .note")).to_contain_text("no Bench Wiring drawing")
    p.shot("23-diagram-fault")
    page.locator("#diagram-node").select_option("node-gone")
    expect(page.locator(".topology > .node .bad")).to_contain_text("Offline")
    expect(page.locator(".topology li .unknown").first).to_contain_text("Unknown")
    p.shot("24-diagram-offline")
    page.locator("#diagram-node").select_option("node-sleepy")
    expect(page.locator(".topology li .good")).to_have_count(0)
    expect(page.locator(".topology > .node .sleeping")).to_contain_text("Sleeping")
    p.shot("25-diagram-sleeping")
    page.locator("#diagram-node").select_option("node-old")
    expect(page.locator(".topology > .node")).to_contain_text("not reported")
    page.locator(".topology > .node").click()
    expect(page.locator(".components")).to_be_visible()
    step("menu, simple diagram, wires, their fallbacks and every state")

    for code in ("ru", "de", "es", "en"):
        words = catalog.words(code)
        p.prefer("language", code)
        for path, word in (("hardware/diagram", "d_diagram"), ("hardware/nodes/node-soil/diagram", "d_wires")):
            p.go(path)
            expect(page.locator("main")).to_contain_text(words[word])
            expect(page.locator(".spot").first).to_be_visible()
            text = page.locator("main").inner_text()
            assert not re.search(r"\b(h|d)_[a-z]", text), "an untranslated key"
            if code == "ru":
                p.shot("26-ru-" + word)
    p.prefer("theme", "dark")
    p.shot("27-diagram-dark")
    p.go("hardware/nodes/node-pump/diagram")
    expect(box).to_have_count(9)
    p.shot("28-diagram-eight-dark")
    page.set_viewport_size({"width": 390, "height": 844})
    for path, name in (("hardware/diagram", "29-all-phone"), ("hardware/nodes/node-soil/diagram", "30-wires-phone"),
                       ("hardware/nodes/node-pump/diagram", "31-eight-phone"), ("hardware/nodes/node-pump", "32-node-phone")):
        p.go(path)
        expect(page.locator(".spot").first).to_be_visible()
        page.wait_for_timeout(500)
        wide = page.evaluate("document.documentElement.scrollWidth - innerWidth")
        assert wide <= 0, f"{path} is {wide} px too wide"
        p.shot(name)
    page.set_viewport_size({"width": 1280, "height": 900})
    p.prefer("theme", "light")
    step("diagrams in four languages, dark and on a phone")


def components(p):
    p.go("hardware/nodes/node-soil")
    expect(p.part("soil-0")).to_contain_text("Working")
    expect(p.part("soil-0")).to_contain_text("DFRobot SEN0601")
    expect(p.part("soil-0")).to_contain_text("Moisture:")
    expect(p.part("co2-0")).to_contain_text("co2")
    expect(p.part("co2-0")).to_contain_text("not in the hardware catalog")
    p.shot("03-node")
    p.part("co2-0").get_by_role("link").click()
    expect(p.page.locator("h2.page-title")).to_contain_text("co2-0")
    expect(p.page.locator(".pump, .light-control")).to_have_count(0)
    step("an unknown Component is shown with its own words and without controls")

    p.go("hardware/nodes/node-soil")
    do("change")
    expect(p.part("co2-0")).to_have_count(0, timeout=SLOW)
    expect(p.part("air-0")).to_be_visible(timeout=SLOW)
    step("a changed set of Components shows up by itself")

    p.go("hardware/nodes/node-pico")
    expect(p.part("soil-0")).to_contain_text("Not responding")
    expect(p.part("soil-0").locator(".good")).to_have_count(0)
    p.go("hardware/nodes/node-gone")
    expect(p.part("soil-0")).to_contain_text("Unknown, Node offline")
    p.go("hardware/nodes/node-old")
    expect(p.page.get_by_text("This firmware does not describe its hardware yet")).to_be_visible()
    expect(p.part("soil-0")).to_contain_text("Working")
    p.go("hardware/nodes/node-pico")
    expect(p.page.locator(".unavailable")).to_contain_text("Battery mode")
    expect(p.page.locator("#power option")).to_have_count(1)
    expect(p.page.locator("button", has_text=re.compile("restart|update|scan", re.I))).to_have_count(0)
    step("nothing absent looks healthy, nothing unsupported has a button")


def two_editors(p):
    """Sixth review P1-04: an edit keeps the revision it started from. Another
    operator saves meanwhile and the page refreshes in the background; the
    stale edit is refused, not saved or applied over the newer plan."""
    page = p.page
    path = "/nodes/node-soil/components/plan"
    p.go("hardware/nodes/node-soil/config")
    rows = page.locator("table.list.config tbody tr")
    expect(rows.first).to_be_visible(timeout=SLOW)
    count = rows.count()
    rows.nth(count - 1).get_by_role("button", name="Remove").click()
    expect(rows).to_have_count(count - 1)
    plan = api("GET", path)
    other = plan["desired"]["components"] + [{"id": "air-9", "model": "sht45"}]
    saved = api("PUT", path, {"components": other, "revision": plan["revision"]})
    # Two refreshes bring the newer revision; the open edit stays as it is.
    page.wait_for_timeout(12_000)
    expect(rows).to_have_count(count - 1)
    for button in ("Save plan", "Apply"):
        page.get_by_role("button", name=button, exact=True).click()
        expect(page.get_by_role("alert")).to_be_visible()
        now = api("GET", path)
        assert now["revision"] == saved["saved_revision"], (button, now["revision"])
        assert any(c["id"] == "air-9" for c in now["desired"]["components"]), button
    # Loaded again, the page shows the other operator's plan.
    page.reload()
    expect(rows).to_have_count(len(other), timeout=SLOW)
    api("PUT", path, {"components": plan["desired"]["components"], "revision": saved["saved_revision"]})
    step("an edit open across another operator's save is refused, not saved or applied")


def apply_after_refusal(p):
    """Seventh review P1-03: Apply saves, then the Hub refuses to send (here
    a duplicate id, 422). The edit stays open on the revision it saved: Apply
    again without a change saves nothing new, and after the correction Apply
    saves and sends instead of being refused as changed elsewhere."""
    page = p.page
    path = "/nodes/node-demo/components/plan"
    p.go("hardware/nodes/node-demo/config")
    # Loaded now, so the page shows the newest revision before the edit.
    page.reload()
    rows = page.locator("table.list.config tbody tr")
    expect(rows.nth(1)).to_be_visible(timeout=SLOW)
    before = api("GET", path)
    errors = [i for i in before["issues"] if i["severity"] == "error"]
    assert not errors, errors
    ids = [c["id"] for c in before["desired"]["components"]]
    second = rows.nth(1).locator("td").first.locator("input")
    real = second.input_value()
    second.fill(rows.nth(0).locator("td").first.locator("input").input_value())
    second.press("Tab")
    apply = page.get_by_role("button", name="Apply", exact=True)
    apply.click()
    expect(page.get_by_role("alert")).to_be_visible()
    saved = api("GET", path)["revision"]
    assert saved == before["revision"] + 1, (saved, before["revision"])
    apply.click()
    expect(page.get_by_role("alert")).to_be_visible()
    assert api("GET", path)["revision"] == saved, "a retry saved again"
    second.fill(real)
    second.press("Tab")
    apply.click()
    wait("the corrected plan is saved", lambda: api("GET", path)["revision"] > saved)
    expect(page.get_by_role("alert")).to_have_count(0)
    after = api("GET", path)
    assert [c["id"] for c in after["desired"]["components"]] == ids, after["desired"]
    step("an apply refused after its save is corrected and applied without a reload")


def names_and_settings(p):
    page = p.page
    p.go("hardware/nodes/node-soil")
    form = page.locator("form.rename")
    form.locator("input").fill("Window sill")
    interval = page.locator("#interval")
    interval.fill("25")
    # Two refreshes and new telemetry must not touch what is typed.
    seen = p.fact("Last contact").inner_text()
    page.wait_for_timeout(12_000)
    assert p.fact("Last contact").inner_text() != seen
    expect(form.locator("input")).to_have_value("Window sill")
    expect(interval).to_have_value("25")
    form.get_by_role("button").click()
    expect(page.locator("h2.page-title")).to_contain_text("Window sill")
    expect(interval).to_have_value("25")
    page.locator(".settings form").nth(1).get_by_role("button").click()
    wait("the interval", lambda: api("GET", "/hardware/nodes/node-soil")["telemetry_interval_seconds"] == 25)
    wait("the Node applies it", lambda: (lambda c: c["desired_version"] == c["applied_version"])(
        api("GET", "/hardware/nodes/node-soil")["config"]))
    interval.fill("5")
    page.locator(".settings form").nth(1).get_by_role("button").click()
    # The browser's own bounds stop it before anything is sent.
    assert api("GET", "/hardware/nodes/node-soil")["telemetry_interval_seconds"] == 25
    p.go("hardware/nodes/node-soil/components/soil-0")
    page.locator("form.rename input").fill("Basil probe")
    page.locator("form.rename button").click()
    expect(page.locator("h2.page-title")).to_contain_text("Basil probe")
    p.shot("04-sensor")
    p.go("hardware")
    page.locator("form.rename input").fill("Home")
    page.locator("form.rename button").click()
    expect(page.locator("h2.page-title")).to_contain_text("Home")
    expect(page.locator(".top .brand small")).to_have_text("Home")
    expect(page.locator(".changes .did").first).to_have_text("Hub renamed")
    expect(page.locator(".changes")).not_to_contain_text(re.compile(r"PATCH|/api/v1"), use_inner_text=True)
    step("names of Hub, Node and Component, the interval, and typing survives telemetry")


def pump(p):
    page = p.page
    pump_page = "hardware/nodes/node-pump/components/pump-0"
    p.go(pump_page)
    expect(page.locator(".pump")).to_contain_text("Do not connect a real pump yet")
    expect(page.locator(".pump form.water")).to_have_count(0)
    expect(page.locator(".unavailable")).to_contain_text("not assigned to a plant")

    plant = "/plants/test-plant"
    api("POST", "/profiles", {
        "profile_id": "test", "name": "Test", "target_min_vwc": 28.0, "target_max_vwc": 45.0, "dose_ml": 10.0,
        "max_doses_per_cycle": 3, "max_daily_ml": 300.0, "dry_confirm_minutes": 30, "cooldown_hours": 6.0,
        "absorption_minutes": 15, "recovery_delta_vwc": 3.0, "tank_min_percent": 15.0, "command_ttl_seconds": 15})
    api("POST", "/plants", {"plant_id": "test-plant", "name": "Test plant", "profile_id": "test", "pot_volume_ml": 2000.0})
    for sensor, point, kind, role in (("soil-0", "default", "soil_moisture", "control"),
                                      ("tank-0", "reservoir", "tank_level", "required"),
                                      ("leak-0", "tray", "leak_state", "required")):
        api("PUT", f"{plant}/bindings/sensors",
            {"node_id": "node-pump", "sensor_id": sensor, "point": point, "kind": kind, "role": role})
    api("PUT", f"{plant}/bindings/actuator", {"node_id": "node-pump", "actuator_id": "pump-0"})
    api("PUT", f"{plant}/measurement-policies/soil_moisture",
        {"target_min": 28.0, "target_max": 45.0, "stale_after_ms": 900000, "confirm_duration_ms": 1800000, "hysteresis": 1.0})
    api("PUT", f"{plant}/measurement-policies/tank_level", {"target_min": 20.0, "stale_after_ms": 900000})
    api("PUT", f"{plant}/measurement-policies/leak_state", {"stale_after_ms": 900000})

    form = page.locator(".pump form.water")
    expect(form).to_have_count(1, timeout=SLOW)
    history = page.locator(".history tbody tr")

    def water(ml):
        form.locator("input").fill(ml)
        form.get_by_role("button").click()

    water("500")
    expect(form.get_by_role("alert")).to_contain_text("up to 80 mL")
    expect(history).to_have_count(0)
    # A stop leaves the pump off, so the Node itself refuses the dose.
    before = api("GET", "/hardware/nodes/node-pump")["config"]["desired_version"]
    page.get_by_role("button", name="Stop the pump").click()
    expect(page.locator(".pump")).to_contain_text("Stop sent")
    wait("the stop", lambda: (api("GET", "/hardware/nodes/node-pump")["config"]["applied_version"] or 0) > before)
    water("10")
    expect(form.get_by_role("status")).to_contain_text("Accepted by the Hub")
    expect(history.first).to_contain_text("Refused", timeout=SLOW)
    expect(history.first).to_contain_text("The pump is switched off or not ready.")
    step("the stop works, and a dose the Node refuses is shown as refused")

    version = api("GET", "/hardware/nodes/node-pump")["config"]["desired_version"]
    api("PUT", "/nodes/node-pump/config", {"telemetry_interval_seconds": 10,
        "pump": {"ml_per_second": 8.2, "enabled": True}, "tank": {"min_percent": 15.0},
        "sensors": {"soil": True, "weight": True, "tank": True, "leak": True}})
    wait("the pump settings", lambda: api("GET", "/hardware/nodes/node-pump")["config"]["applied_version"] > version)

    # The answer of the first request is lost. Pressing again must not add a dose.
    lost = []

    def lose(route):
        if lost:
            return route.continue_()
        route.fetch()
        lost.append(route.request.headers["idempotency-key"])
        route.abort()

    page.route("**/plants/*/water", lose)
    before = len(api("GET", "/nodes/node-pump/commands")["commands"])
    water("20")
    expect(form.get_by_role("alert")).to_be_visible()
    form.get_by_role("button").click()
    expect(form.get_by_role("status")).to_contain_text("Accepted by the Hub")
    page.unroute("**/plants/*/water")
    assert len(api("GET", "/nodes/node-pump/commands")["commands"]) == before + 1
    expect(history.first).to_contain_text("Completed", timeout=SLOW)
    expect(history.first).to_contain_text("20 mL")
    expect(p.fact("Left of the 24-hour limit")).to_have_text("480 mL", timeout=SLOW)
    p.shot("05-pump")
    step("a completed dose, and a repeated request runs the pump once")

    do("freeze")
    page.wait_for_timeout(1000)
    sent = api("GET", "/nodes/node-pump/commands")["commands"][0]["id"]
    water("10")
    wait("the command", lambda: api("GET", "/nodes/node-pump/commands")["commands"][0]["id"] != sent, 10)
    expect(history.first).to_contain_text("no result yet", timeout=SLOW)
    expect(history.first).to_contain_text("Expired", timeout=90_000)
    step("a dose without an answer expires")

    # The pot may have the water, so nothing more is sent: not after the Node
    # is back, and not after a restart of the Hub, until a person has looked.
    plant_page = "plants/test-plant"
    reasons = lambda: [l["reason"] for l in api("GET", plant)["lockouts"]]
    do("hub-stop")
    do("hub-start")
    wait("the Hub", lambda: "unconfirmed_dose" in reasons())
    do("kill-pump")
    p.go(plant_page)
    expect(page.locator("section.watering")).to_contain_text("the Node never said what happened", timeout=SLOW)
    expect(page.locator("section.watering form")).to_have_count(0)
    p.shot("05b-unconfirmed")
    page.get_by_role("button", name="I checked the pot").click()
    wait("the confirmation", lambda: "unconfirmed_dose" not in reasons())
    expect(page.locator("section.watering")).not_to_contain_text("the Node never said what happened")
    do("start-pump")
    wait("the Node", lambda: api("GET", "/hardware/nodes/node-pump")["state"] == "online")
    step("an unanswered dose blocks across a restart of the Hub until a person confirms")

    p.go("hardware/nodes/node-pump/components/light-1")
    light = page.locator(".light-control")
    light.get_by_role("button", name="On", exact=True).click()
    expect(light).to_contain_text("target 100 %", timeout=SLOW)
    light.get_by_role("button", name="Off", exact=True).click()
    expect(light).to_contain_text("target 0 %", timeout=SLOW)
    step("a grow light")


def plants(p):
    """Everything about a plant from the page: two plants on one Node, two equal
    sensors, a replaced sensor."""
    page = p.page
    api("PATCH", "/nodes/node-twins", {"name": "Twins"})
    for part, name in (("soil-0", "right"), ("soil-1", "left")):
        api("PATCH", f"/nodes/node-twins/components/{part}", {"name": name})
    p.go("hardware/nodes/node-soil")
    page.locator(".tabs").get_by_role("link", name="Plants").click()
    for name in ("Basil", "Mint"):
        p.go("plants")
        page.locator(".add-plant").click()
        form = page.locator("form.new-plant")
        expect(page.locator(".item.species")).to_have_count(23)
        if name == "Basil":
            # Found by its Russian name too, and shown before anything is stored.
            page.get_by_role("searchbox").fill("базилик")
            expect(page.locator(".item.species")).to_have_count(2)
            page.locator(".item.species").first.click()
            expect(form.locator("input").nth(1)).to_have_value("Ocimum basilicum")
            expect(page.locator(".new-plant-form")).to_contain_text("Basil")
            credit = page.locator(".new-plant-form figcaption a")
            assert credit.count() == 2 and all("https://" in a.get_attribute("href") for a in credit.all()), "photo credit"
        else:
            page.locator(".item.species.own").click()
            expect(form.locator("input").nth(1)).to_have_value("")
        form.locator("input").first.fill(name)
        form.locator("[type=submit]").click()
        expect(page.locator("h2.page-title")).to_have_text(name)
        bind = page.locator("form.bind")
        option = bind.locator("select").first.locator("option", has_text=re.compile("Twins.*(left|right).*Moisture"))
        expect(option).to_have_count(2, timeout=SLOW)
        bind.locator("select").first.select_option(option.nth(1 if name == "Basil" else 0).get_attribute("value"))
        expect(bind.locator("select").nth(1)).to_have_value("control")
        bind.get_by_role("button").click()
        expect(page.locator(".bindings tbody tr")).to_have_count(1)
        expect(page.locator(".bindings tbody")).to_contain_text("left" if name == "Basil" else "right")
    # The other sensor takes over: same plant, one binding, the same role.
    page.get_by_role("button", name="Replace").click()
    expect(page.locator("form.bind")).to_contain_text("Replace right with")
    choices = page.locator("form.bind select").first
    choices.select_option(choices.locator("option", has_text="left").get_attribute("value"))
    page.locator("form.bind").get_by_role("button", name="Save").click()
    expect(page.locator(".bindings tbody")).to_contain_text("left")
    expect(page.locator(".bindings tbody tr")).to_have_count(1)
    expect(page.locator("section.watering")).to_contain_text("This plant has no pump.")
    page.get_by_role("button", name='Save as "needs water"').click()
    expect(page.locator("section.reference")).to_contain_text(re.compile(r"Needs water\s*\d"), timeout=SLOW)
    # The kind alone sets no limit and no watering, and the numbers for soil
    # stay locked until the sensor was compared with this pot.
    page.locator(".species-form input").fill("Spearmint")
    page.locator(".species-form button").click()
    expect(page.locator(".identity")).to_contain_text("Mentha spicata")
    expect(page.locator(".settings")).to_contain_text("Starting values")
    expect(page.locator("#apply-preset")).to_have_count(0)
    mint = next(x for x in api("GET", "/plants")["plants"] if x["name"] == "Mint")
    assert mint["species"] == "Mentha spicata" and not mint["applied_preset_id"], mint
    assert not mint.get("auto_water") and not mint.get("automatic_watering_enabled"), mint
    p.shot("37-plant-species")
    page.locator("form.rename input").fill("Peppermint")
    page.locator("form.rename button").click()
    expect(page.locator("h2.page-title")).to_have_text("Peppermint")
    p.shot("05c-plant")
    p.go("hardware/nodes/node-twins/components/soil-1")
    expect(page.locator("main")).to_contain_text("Basil")
    expect(page.locator("main")).to_contain_text("Peppermint")
    page.get_by_role("link", name="Peppermint").click()
    page.get_by_role("button", name="Remove the plant").click()
    expect(page.locator(".list.plants tbody tr")).to_have_count(2)
    p.shot("05d-plants")
    step("plants: add, assign, replace, reference, type, rename, remove; one Node for two plants")

    # A pump that nobody released: the page says why, and the Hub refuses too.
    api("PUT", "/plants/test-plant/bindings/actuator", {"node_id": "node-twins", "actuator_id": "pump-0"})
    p.go("plants/test-plant")
    expect(page.locator("section.watering")).to_contain_text("M11-001", timeout=SLOW)
    expect(page.locator("section.watering form")).to_have_count(0)
    code = page.evaluate("""async () => (await fetch('/api/v1/nodes/node-twins/config', {method: 'PUT',
        headers: {'Content-Type': 'application/json'}, body: JSON.stringify({telemetry_interval_seconds: 10,
        pump: {ml_per_second: 1, enabled: true}, tank: {min_percent: 15}})})).status""")
    assert code == 409, code
    api("PUT", "/plants/test-plant/bindings/actuator", {"node_id": "node-pump", "actuator_id": "pump-0"})
    step("a pump that is not released is refused by the Hub, not only by the page")

    p.go("hardware/nodes/node-old")
    expect(page.locator("#power option")).to_have_count(1)
    expect(page.locator(".unavailable")).to_contain_text("no limit of its own on sleep")
    p.go("hardware/nodes/node-soil")
    expect(page.locator(".settings")).to_contain_text("Experimental")
    expect(page.locator("#power option")).to_have_count(6)
    p.go("settings")
    expect(page.locator("#zone")).to_have_count(1)
    expect(page.locator("#storage")).to_be_visible()
    system = page.locator(".system")
    system.locator(".licenses summary").click()
    assert system.locator(".licenses li").count() >= 30, "licences"
    assert all(i.locator("a").count() == 2 for i in system.locator(".licenses li").all()), "source and licence"
    expect(system).to_contain_text("Protocol version")
    status = api("GET", "/hub/status")
    expect(system).to_contain_text(status["build"]["version"])
    expect(page.locator(".top")).not_to_contain_text(status["build"]["version"])
    p.shot("05e-settings")
    step("sleep is offered only by a Node that limits it, and the settings page")


def proxy(p):
    """Only the listed changes pass, and only from this page."""
    ask = """async ([method, path, body]) => (await fetch('/api/v1' + path, {method,
        headers: {'Content-Type': 'application/json'}, body: JSON.stringify(body)})).status"""
    for method, path in (("POST", "/nodes/node-soil/commands/calibrate"), ("DELETE", "/nodes/node-soil"),
                         ("POST", "/profiles"), ("POST", "/plants/test-plant/offline-policy/enable"),
                         ("PUT", "/plants/test-plant/measurement-policies/soil_moisture")):
        assert p.page.evaluate(ask, [method, path, {}]) == 405, path
    request = urllib.request.Request(f"{UI}/api/v1/nodes/node-pump/pump/stop", b"", {"Origin": "http://evil.example"})
    try:
        urllib.request.urlopen(request, timeout=5)
        raise AssertionError("a foreign page passed the proxy")
    except urllib.error.HTTPError as e:
        assert e.code == 405, e.code
    step("the proxy passes only the listed changes from its own page")


def outages(p):
    page = p.page
    p.go("hardware")
    expect(p.fact("MQTT broker")).to_have_text("Connected")
    do("broker-stop")
    expect(p.fact("MQTT broker")).to_have_text("Disconnected", timeout=60_000)
    expect(p.fact("Status")).to_have_text("Needs attention")
    expect(page.get_by_text("no connection to the MQTT broker")).to_be_visible()
    do("broker-start")
    expect(p.fact("MQTT broker")).to_have_text("Connected", timeout=90_000)
    step("loss and return of the broker")
    do("hub-stop")
    expect(page.locator(".banner").first).to_be_visible(timeout=SLOW)
    expect(page.locator("h2.page-title")).to_contain_text("Home")
    do("hub-start")
    expect(page.locator(".banner")).to_have_count(0, timeout=60_000)
    expect(page.locator("h2.page-title")).to_contain_text("Home")
    p.go("hardware/nodes")
    expect(p.row("node-soil")).to_contain_text("Window sill")
    expect(p.row("node-gone")).to_contain_text("Offline")
    step("a restart of the Hub keeps Nodes and names")


def stop_all(p):
    page = p.page
    for path in ("", "plants", "hardware/nodes", "settings"):
        p.go(path)
        expect(page.locator("#stop-all")).to_be_visible()
    seen = {e["id"] for e in api("GET", "/audit?limit=200")["entries"]}
    page.locator("#stop-all").click()
    expect(page.locator(".stop-result .note")).to_contain_text("Stop sent to every Node")
    stops = {e["path"] for e in api("GET", "/audit?limit=200")["entries"] if e["id"] not in seen and e["path"].endswith("/pump/stop")}
    nodes = {f"/api/v1/nodes/{n['node_id']}/pump/stop" for n in api("GET", "/nodes")["nodes"]}
    assert stops == nodes, (stops, nodes)
    # One Node without an answer must not look like success.
    page.route("**/nodes/node-pump/pump/stop", lambda route: route.abort())
    page.locator("#stop-all").click()
    expect(page.locator(".stop-result .bad")).to_contain_text("STOP WAS NOT SENT: node-pump")
    p.shot("35-stop-failed")
    page.unroute("**/nodes/node-pump/pump/stop")
    step("one button stops the pumps of all Nodes and says when it could not")


def catalog(p):
    """Every known part, one page for each, with and without Bench Wiring."""
    page = p.page
    items = api("GET", "/hardware/catalog")["items"]
    p.go("hardware/catalog")
    cards = page.locator(".item")
    expect(cards).to_have_count(len(items))
    pico = cards.filter(has_text="Pico 2 W")
    expect(pico).not_to_contain_text("Checked on real hardware")
    expect(cards.filter(has_text="SEN0601")).to_contain_text("Checked on real hardware")
    p.shot("40-catalog")
    page.get_by_role("searchbox").fill("sht45")
    expect(cards).to_have_count(1)
    page.get_by_role("searchbox").fill("")
    page.locator("#category").select_option("pumps")
    expect(cards).to_have_count(sum(i["entry"]["category"] == "pumps" for i in items))
    page.locator("#category").select_option("")
    page.locator("#maker").select_option("DFRobot")
    expect(cards).to_have_count(sum(i["entry"].get("manufacturer") == "DFRobot" for i in items))
    page.locator("#maker").select_option("")
    page.locator("#support").select_option("hardware_verified")
    expect(cards).to_have_count(sum("hardware_verified" in i["entry"].get("support", []) for i in items))
    page.locator("#support").select_option("")
    page.locator("#used").check()
    expect(cards.filter(has_text="SEN0601")).to_be_visible()
    assert cards.count() < len(items)
    page.locator("#used").uncheck()
    # The descriptions come from Bench Wiring. Without them the page says so.
    cards.filter(has_text="SEN0601").click()
    expect(page.locator("h2.page-title")).to_contain_text("DFRobot SEN0601")
    expect(page.locator("main")).to_contain_text("Window sill")
    expect(page.locator(".support")).to_contain_text("firmware/node-app/src/sensors.rs")
    expect(page.locator("main")).to_contain_text("no data")
    p.shot("41-part-without-details")
    p.go("hardware/catalog/no-such-part")
    expect(page.locator("main .note, main .banner, main [role=alert]").first).to_be_visible()
    step("the hardware catalog: filters, status, a page without details and an unknown part")


def activity(p):
    page = p.page
    p.go("hardware")
    page.locator(".tabs").get_by_role("link", name="Activity").click()
    rows = page.locator(".log tbody tr")
    expect(rows.first).to_be_visible()
    text = page.locator(".log").inner_text()
    assert "/api/v1" not in text and not re.search(r"\b[a-z]+_[a-z_]+\b", text.replace("Technical details", "")), text
    rows.first.locator("summary").click()
    expect(rows.first.locator("pre")).to_be_visible()
    page.locator("#log-kind").select_option("user")
    # The first row can be a user's before the filter answers.
    expect(page.locator(".log .who:not(.user)")).to_have_count(0)
    expect(rows.first.locator(".who")).to_have_class(re.compile("user"))
    assert set(page.locator(".log .who").all_inner_texts()) == {page.locator(".log .who").first.inner_text()}
    page.locator("#log-kind").select_option("")
    page.locator("#log-node").select_option("node-soil")
    expect(page.locator("#log-component")).to_be_visible()
    expect(rows.first).to_contain_text("Window sill")
    p.shot("42-activity")
    page.get_by_role("searchbox").fill("nothing like this")
    expect(rows).to_have_count(0)
    page.get_by_role("button", name=re.compile("reset|clear", re.I)).click()
    expect(rows.first).to_be_visible()
    first = rows.first.inner_text()
    page.get_by_role("button", name="Older").click()
    expect(page.locator(".pager")).to_contain_text("2")
    expect(rows.first).not_to_have_text(first)
    page.get_by_role("button", name="Newer").click()
    expect(page.locator(".pager")).to_contain_text("1")
    answer = json.dumps(api("GET", "/activity?limit=200")).lower()
    for word in ("password", "token", "secret"):
        assert word not in answer, word
    step("the activity log: words, filters, search, pages, nothing secret")


def many(p):
    page = p.page
    p.go("hardware/nodes")
    do("ten")
    expect(page.locator(".list tbody tr")).to_have_count(11, timeout=SLOW)
    step("11 Nodes")
    do("hundred")
    wait("100 Nodes", lambda: api("GET", "/hardware/nodes")["total"] == 100, 60)
    expect(page.locator(".pager")).to_contain_text("1 - 50 of 100", timeout=SLOW)
    page.get_by_role("button", name="Next").click()
    expect(page.locator(".pager")).to_contain_text("51 - 100 of 100")
    page.get_by_role("searchbox").fill("many-093")
    expect(page.locator(".list tbody tr")).to_have_count(1)
    page.get_by_role("searchbox").fill("")
    start = time.time()
    api("GET", "/hardware/nodes?limit=50")
    print(f"   list of 100 Nodes answered in {(time.time() - start) * 1000:.0f} ms", flush=True)
    p.go("hardware")
    expect(page.locator(".tile").first).to_have_text("100Registered", timeout=SLOW)
    p.shot("06-hub")
    p.go("hardware/firmware")
    # The page's own note: the stop result of an earlier check stays in the top bar.
    expect(page.locator(".note:not(.stop-result .note)").first).to_contain_text("not supported yet")
    boards = page.locator(".firmware")
    expect(boards).to_have_count(50)
    expect(page.locator("main")).to_contain_text("One slot, cable only")
    page.get_by_role("button", name="Next").click()
    expect(page.locator("main")).to_contain_text("Two slots")
    expect(page.locator("main button", has_text=re.compile("install|roll back|start", re.I))).to_have_count(0)
    p.shot("07-firmware")
    step("100 Nodes in pages")


def looks(p):
    page = p.page
    for code in ("ru", "de", "es", "en"):
        words = catalog.words(code)
        p.prefer("language", code)
        p.go("hardware/nodes/node-pump/components/pump-0")
        expect(page.locator(".pump")).to_contain_text(words["h_pump_note"])
        p.go("hardware/nodes/node-pump")
        expect(page.locator(".components")).to_contain_text(words["h_k_irrigation_pump"])
        for path in ("plants", "plants/test-plant", "new-plant", "settings", "hardware/nodes/node-pump", "hardware/catalog",
                     "hardware/catalog/sen0601", "activity", "hardware/firmware"):
            p.go(path)
            expect(page.locator(".block, .item").first).to_be_visible()
            page.wait_for_timeout(300)
            text = page.locator("main").inner_text()
            assert not re.search(r"\b(a|c|d|h|pl|s|ab)_[a-z]", text), "an untranslated key"
            if code == "ru" and path == "plants/test-plant":
                p.shot("08b-plant-ru")
        if code == "ru":
            p.shot("08-node-ru")
    p.prefer("theme", "dark")
    p.shot("09-node-dark")
    page.set_viewport_size({"width": 390, "height": 844})
    for path, name in (("hardware/nodes", "10-nodes-phone"), ("hardware/nodes/node-pump", "11-node-phone"),
                       ("hardware/nodes/node-pump/components/pump-0", "12-pump-phone"), ("hardware", "13-hub-phone"),
                       ("plants", "14-plants-phone"), ("plants/test-plant", "15-plant-phone"), ("settings", "16-settings-phone"),
                       ("hardware/catalog", "17-catalog-phone"), ("hardware/catalog/sen0601", "17b-part-phone"),
                       ("new-plant", "18-species-phone"), ("activity", "18b-activity-phone"), ("hardware/firmware", "18c-firmware-phone")):
        p.go(path)
        expect(page.locator(".block, .item").first).to_be_visible()
        page.wait_for_timeout(500)
        wide = page.evaluate("document.documentElement.scrollWidth - innerWidth")
        assert wide <= 0, f"{path} is {wide} px too wide"
        p.shot(name)
    page.set_viewport_size({"width": 1280, "height": 900})
    p.prefer("theme", "light")
    step("four languages, dark theme, a phone screen")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--shots", type=Path, required=True)
    parser.add_argument("--only")
    args = parser.parse_args()
    shots = args.shots
    checks = (empty, registration, diagrams, components, two_editors, apply_after_refusal, names_and_settings, pump, plants, proxy, outages, stop_all, catalog, activity, many, looks)
    if args.only:
        only = args.only.split(",")
        checks = (registration, *(c for c in checks if c.__name__ in only))
        assert len(checks) == 1 + len(only), args.only
    wait("the Hub", lambda: api("GET", "/hub/status")["mqtt"]["connected"])
    with sync_playwright() as pl:
        chrome = pl.chromium.launch(channel="chrome")
        page = chrome.new_page(locale="en-US", viewport={"width": 1280, "height": 900})
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.on("console", lambda m: errors.append(m.text) if "panicked" in m.text else None)
        page.on("dialog", lambda d: d.accept())
        page.goto(UI)
        page.evaluate("localStorage.setItem('rhizo-ui-refresh', '5')")
        page.reload()
        p = Pages(page, shots)
        try:
            for check in checks:
                check(p)
        except BaseException:
            p.shot("failed")
            print(*errors, sep="\n")
            raise
        assert not errors, errors
        chrome.close()
    print("all checks passed", flush=True)


if __name__ == "__main__":
    main()
