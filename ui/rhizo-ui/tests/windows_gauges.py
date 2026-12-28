"""Battery fuel gauges end to end (ADR-036), isolated: a throwaway broker, a
temporary Hub database, the simulator's virtual gauges and Chrome. No real
Node, no module, no cell, no measurement. Run with the dashboard built for
127.0.0.1:19981 (RHIZO_UI_HUB=http://127.0.0.1:19981 trunk build --release).

1. A SparkFun Battery Babysitter is added through the Component plan with the
   LaskaKit 6060100 profile; the Node reports a BQ27441-G1A and every reading.
2. The source names the battery and the gauge; the remaining share comes from
   the gauge, its energy is labelled an estimate.
3. A gauge reset is journalled as restored.
4. The plan changes to a DFR0528: current, power and capacities become
   unavailable, the cut-off of V1.1 is shown, 9 % is critical (5 points above
   the cut-off) and raises the energy alert.
5. The HAT cuts its output: the Node goes dark; charger and button bring it
   back with a cold boot.
6. Chrome: the Energy page, the Node's energy page and the plan editor in four
   languages.
"""
import json
import os
import subprocess as sp
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from playwright.sync_api import sync_playwright
import catalog

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "local/evidence/gauges"
HOST = "http://127.0.0.1:"
API = HOST + "19981/api/v1/"
SIM = HOST + "19982/sim/"
UI = HOST + "19983/"
BATTERY = "laskakit-lipol-6060100-5000"


def call(url, data=None, method=None):
    body = json.dumps(data).encode() if data is not None else None
    req = Request(url, body, {"Content-Type": "application/json"}, method=method or ("POST" if body is not None else "GET"))
    try:
        with urlopen(req, timeout=5) as r:
            return r.status, json.loads(r.read() or b"null")
    except HTTPError as e:
        return e.code, json.loads(e.read() or b"null")


def get(url):
    return call(url)[1]


def wait(what, check, seconds=180):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if check():
                return
        except (OSError, KeyError, TypeError):
            pass
        time.sleep(1)
    raise AssertionError("timed out: " + what)


def energy():
    return get(API + "nodes/node-01/energy")


def gauge_model():
    for c in get(API + "hardware/nodes/node-01")["components"]:
        if c["id"] == "gauge-0":
            return c.get("model")
    return None


def plan_with(component):
    plan = get(API + "nodes/node-01/components/plan")
    components = [c for c in plan["desired"]["components"] if c["id"] != "gauge-0"] + [component]
    code, body = call(API + "nodes/node-01/components/plan", {"components": components}, "PUT")
    assert code == 200, body
    code, body = call(API + "nodes/node-01/components/plan/apply", {"revision": body["revision"]})
    assert code in (200, 202), body


def check(start, env, work):
    hub = start([ROOT / "target/debug/rhizo-hub.exe"], env)
    wait("Hub", lambda: urlopen(HOST + "19981/health/live", timeout=1).status == 200)
    node = start([ROOT / "target/debug/node-simulator.exe", "--node-id", "node-01", "--broker", env["RHIZO_HUB__MQTT__BROKER_URL"],
                  "--control-port", "19982", "--telemetry-interval", "10", "--no-noise", "--sensors", "soil",
                  "--state-file", "sim.json"], env)
    wait("registered", lambda: get(API + "hardware/nodes/node-01")["components"])
    # 1. The Babysitter through the plan, with its battery and charge current.
    plan_with({"id": "gauge-0", "model": "sparkfun-battery-babysitter",
               "gauge": {"battery": BATTERY, "charge_ma": 500.0}})
    wait("BQ27441-G1A reported", lambda: gauge_model() == "bq27441-g1a", 120)
    # The plan sends a whole configuration with the Hub's 300 s interval; this
    # test reads every 10 s. A whole configuration, the pump left disabled.
    def every_10_s():
        code, body = call(API + "nodes/node-01/config", {"telemetry_interval_seconds": 10,
            "pump": {"ml_per_second": 8.2, "enabled": False}, "tank": {"min_percent": 15},
            "power": {"mode": "always_on"}}, "PUT")
        assert code < 300, body
    every_10_s()
    code, body = call(API + "nodes/node-01/energy/source", {"kind": "battery", "battery": BATTERY, "gauge": "gauge-0"}, "PUT")
    assert code == 200 and body["source"]["capacity_mah"] == 5000.0, body
    try:
        wait("gauge readings", lambda: energy()["gauge"]["readings"]["battery_current"]["value"] is not None, 90)
    except AssertionError:
        import sqlite3
        with sqlite3.connect(Path(work) / "test.sqlite") as db:
            print("db", db.execute("SELECT kind, sensor_id, quality, count(*), max(received_at) FROM measurements WHERE kind LIKE 'battery%' GROUP BY 1,2,3").fetchall(), flush=True)
            print("quarantine", [str(r)[:400] for r in db.execute("SELECT * FROM quarantined_messages ORDER BY rowid DESC LIMIT 2").fetchall()], flush=True)
        print("energy", json.dumps(energy())[:1500], flush=True)
        print("sim gauge", get(SIM + "gauge"), flush=True)
        raise
    e = energy()
    assert e["gauge"]["unavailable"] == [], e["gauge"]
    assert e["remaining_basis"] == "gauge", e["remaining_basis"]
    assert e["gauge"]["remaining"]["quality"] == "estimated"
    assert e["gauge"]["readings"]["battery_current"]["value"] < 0, "discharging"
    wait("configured journalled", lambda: get(API + "journal?kind=power.gauge_configured")["items"], 120)
    print("Babysitter: BQ27441-G1A, all readings, share from the gauge", flush=True)
    # 3. The gauge loses its configuration and the Node restores it.
    call(SIM + "gauge", {"reset": True})
    wait("restored journalled", lambda: get(API + "journal?kind=power.gauge_restored")["items"], 120)
    print("gauge reset restored and journalled", flush=True)
    # 4. A DFR0528 instead: voltage and charge only, cut-off by version.
    plan_with({"id": "gauge-0", "model": "dfr0528", "gauge": {"battery": BATTERY}})
    wait("DFR0528 reported", lambda: gauge_model() == "dfr0528", 120)
    every_10_s()
    wait("HAT readings", lambda: energy()["gauge"]["model"] == "dfr0528" and energy()["gauge"]["readings"]["battery_percent"]["value"] is not None, 90)
    g = energy()["gauge"]
    assert set(g["unavailable"]) >= {"battery_current", "battery_power", "battery_remaining_capacity"}, g
    assert g["cutoff"]["version"] == "V1.1" and g["cutoff"]["off_below_percent"] == 5, g["cutoff"]
    # V1.1 cuts at 5 %, so the Hub's critical level is at least 10 %.
    call(SIM + "gauge", {"percent": 9.0})
    wait("critical above the cut-off", lambda: energy()["energy_state"] == "critical", 180)
    wait("energy alert", lambda: any(a["kind"] == "power.energy_low" and a["state"] != "resolved" for a in get(API + "alerts")), 120)
    print("DFR0528: unavailable readings, V1.1 cut-off, critical at 9 %, alert", flush=True)
    # 5. The HAT cuts its output below 5 %; the button at 7 % with a charger.
    call(SIM + "gauge", {"percent": 4.9})
    wait("UPS output off", lambda: get(SIM + "gauge")["ups_off"], 30)
    call(SIM + "gauge", {"charger_ma": 1600.0, "percent": 7.5})
    assert get(SIM + "gauge")["ups_off"], "V1.1 waits for the button"
    call(SIM + "gauge", {"button": True})
    wait("power back", lambda: not get(SIM + "gauge")["ups_off"], 30)
    wait("readings again", lambda: energy()["gauge"]["readings"]["battery_percent"]["value"] is not None, 120)
    print("UPS cut-off and manual restart", flush=True)
    # 6. Browser.
    with sync_playwright() as pl:
        browser = pl.chromium.launch(channel="chrome")
        for lang in ["ru", "en", "de", "es"]:
            words = catalog.words(lang)
            page = browser.new_page(locale=lang, viewport={"width": 1360, "height": 2600})
            page.route("**/*", lambda r: r.continue_() if r.request.url.startswith((UI, HOST + "19981/")) else r.abort())
            page.goto(UI + "#/hardware/nodes/node-01/energy")
            page.get_by_text(words["bt_title"], exact=True).first.wait_for(timeout=20000)
            page.get_by_text(words["bt_unavailable"], exact=True).first.wait_for()
            page.get_by_text(words["bt_cutoff"], exact=False).first.wait_for()
            page.screenshot(path=OUT / f"node-energy-{lang}.png", full_page=True)
            page.goto(UI + "#/hardware/energy")
            page.get_by_text(words["bt_batteries"], exact=True).first.wait_for(timeout=20000)
            page.screenshot(path=OUT / f"energy-{lang}.png", full_page=True)
            page.evaluate("localStorage.setItem('rhizo-ui-advanced', '1')")
            page.goto(UI + "#/hardware/nodes/node-01/config")
            page.reload()
            page.get_by_text(words["sc_converter"], exact=True).first.wait_for(timeout=20000)
            page.locator("option", has_text="LaskaKit").first.wait_for(state="attached")
            page.screenshot(path=OUT / f"plan-{lang}.png", full_page=True)
            if lang == "en":
                changes_driver(page, words)
            page.close()
        browser.close()
    print("browser", flush=True)
    for p in (node, hub):
        p.terminate()
        p.wait(timeout=30)
    print("gauges e2e: all checks passed", flush=True)


def changes_driver(page, words):
    """MOD-02 in the browser: changing an existing Component's model in the
    plan editor shows the fields of the new model's driver at once, before
    saving (review P2): the DFR0528's charge current goes with a DFR0563,
    which lists none, and comes back as the Babysitter's switch settings."""
    def row():
        # Found again after each change: a change re-renders the table.
        rows = page.locator("tr").filter(has=page.locator("input[type=text]"))
        for i in range(rows.count()):
            if rows.nth(i).locator("input[type=text]").first.input_value() == "gauge-0":
                return rows.nth(i)
        raise AssertionError("the gauge row is in the plan editor")

    def charge():
        return row().get_by_text(words["bt_charge"], exact=False).first

    charge().wait_for(timeout=20000)
    row().locator("select").first.select_option("dfr0563")
    page.wait_for_timeout(500)
    assert charge().count() == 0, "a DFR0563 lists no charge current"
    row().locator("select").first.select_option("sparkfun-battery-babysitter")
    try:
        charge().wait_for(timeout=10000)
    except Exception:
        page.screenshot(path=OUT / "plan-model-changed-failed.png", full_page=True)
        print(row().inner_text()[:600], flush=True)
        raise
    row().locator("option", has_text="500").first.wait_for(state="attached")
    page.screenshot(path=OUT / "plan-model-changed-en.png", full_page=True)
    print("plan editor: a model change shows the new driver's fields", flush=True)


def run():
    OUT.mkdir(parents=True, exist_ok=True)
    root = sp.check_output(["wsl", "-e", "wslpath", str(ROOT)], text=True).strip()
    broker = sp.Popen(["wsl", "-e", "bash", "-lc", 'cd "$1" && ./scripts/mqtt/test-broker.sh bash -c \'echo "$MQTT_PORT $RHIZO_TEST_BROKER_CONTAINER"; read -r done\'', "_", root],
                      stdin=sp.PIPE, stdout=sp.PIPE, text=True)
    processes = []
    try:
        port, container = broker.stdout.readline().split()
        os.environ["RHIZO_E2E_BROKER"] = container
        with tempfile.TemporaryDirectory() as work:
            def start(args, env):
                log = open(Path(work) / f"{Path(str(args[0])).stem}-{len(processes)}.log", "w")
                p = sp.Popen(args, cwd=work, env=env, stdout=log, stderr=sp.STDOUT)
                processes.append(p)
                return p
            env = {k: v for k, v in os.environ.items() if not k.startswith("RHIZO_")}
            passwords = dict(line.split("=", 1) for line in (ROOT / ".env").read_text().splitlines() if "=" in line and not line.startswith("#"))
            env.update(RHIZO_HUB__MQTT__BROKER_URL=f"mqtt://127.0.0.1:{int(port)}", RHIZO_HUB__MQTT__PASSWORD=passwords["RHIZO_HUB__MQTT__PASSWORD"],
                       RHIZO_SIMULATOR__PASSWORD=passwords["RHIZO_NODE_01_PASSWORD"], RHIZO_HUB__STORAGE__PATH="test.sqlite",
                       RHIZO_HUB__INGEST__ENABLED="false", RHIZO_HUB__API__BIND="127.0.0.1:19981",
                       RHIZO_HUB__API__CORS_ALLOWED_ORIGINS=json.dumps([UI.rstrip("/")]))
            start(["python", "-m", "http.server", "19983", "--bind", "127.0.0.1", "--directory", ROOT / "ui/rhizo-ui/dist"], os.environ)
            try:
                check(start, env, work)
            except BaseException:
                for f in Path(work).glob("*.log"):
                    text = f.read_text(errors="replace").splitlines()
                    print(f.name, "\n".join(l for l in text if "WARN" in l or "ERROR" in l)[-3000:], flush=True)
                raise
            finally:
                for p in processes:
                    if p.poll() is None:
                        p.terminate()
                        p.wait()
    finally:
        broker.communicate("done\n", timeout=15)


if __name__ == "__main__":
    run()
