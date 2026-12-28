"""Scales end to end (M16), isolated: a throwaway broker, a temporary Hub
database, the simulator's virtual NAU7802 scale and Chrome. No real Node, no
real pump, no measurement. Run with the dashboard built for 127.0.0.1:19981.
"""
import json
import os
import secrets
import subprocess as sp
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from playwright.sync_api import sync_playwright
import catalog

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "local/evidence/scales"
HOST = "http://127.0.0.1:"
API = HOST + "19981/api/v1/"
SIM = HOST + "19982/sim/"
UI = HOST + "19983/"
SCALE = API + "nodes/node-01/scales/scale-0"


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


def previewed(view):
    """What accepting names: the draft and series the preview showed."""
    return {"calibration_id": view["draft_id"], "revision": view["draft_revision"]}


def retry(what, url, data, seconds=120, method=None):
    """A calibration step waits for enough still readings: retried on 409."""
    end = time.time() + seconds
    while True:
        code, body = call(url, data, method)
        if code != 409 or time.time() > end:
            assert code == 200, f"{what}: {code} {body}"
            return body
        time.sleep(2)


FINAL = ("completed", "rejected", "expired", "failed", "interrupted")


def finish(cid):
    wait("run " + cid, lambda: get(API + "commands/" + cid)["status"] in FINAL)
    c = get(API + "commands/" + cid)
    assert c["status"] == "completed", json.dumps(c)[:800]


def active(kind):
    return any(a["kind"] == kind and a["state"] != "resolved" for a in get(API + "alerts"))


def journal(kind):
    return get(API + "journal?kind=" + kind)["items"]


def receiver(work):
    """A webhook receiver in WSL, at a private address the Hub's local scope
    allows. It records each POST; nothing leaves this computer."""
    import threading
    hook = Path(work, "hook.py")
    hook.write_text("""import http.server,json,sys
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body=self.rfile.read(int(self.headers['content-length']))
        print(json.dumps({'headers':dict(self.headers),'body':body.decode()}),flush=True)
        self.send_response(200);self.end_headers();self.wfile.write(b'ok')
    def log_message(self,*a):pass
http.server.HTTPServer(('0.0.0.0',int(sys.argv[1])),H).serve_forever()
""")
    wsl_ip = sp.check_output(["wsl", "-e", "bash", "-lc", "hostname -I"], text=True).split()[0]
    sp.run(["wsl", "-e", "pkill", "-f", "hook.py 19989"])
    proc = sp.Popen(["wsl", "-e", "python3", sp.check_output(["wsl", "-e", "wslpath", str(hook)], text=True).strip(), "19989"],
                    stdout=sp.PIPE, text=True)
    lines = []
    threading.Thread(target=lambda: [lines.append(json.loads(l)) for l in proc.stdout], daemon=True).start()
    return proc, lines, f"http://{wsl_ip}:19989/hook"


def check(start, env, work):
    hub = start([ROOT / "target/debug/rhizo-hub.exe"], env)
    wait("Hub", lambda: urlopen(HOST + "19981/health/live", timeout=1).status == 200)
    sim = lambda: start([ROOT / "target/debug/node-simulator.exe", "--node-id", "node-01", "--broker", env["RHIZO_HUB__MQTT__BROKER_URL"],
                         "--control-port", "19982", "--telemetry-interval", "10", "--no-noise", "--sensors", "soil,tank,leak",
                         "--state-file", "sim.json"], env)
    node = sim()
    wait("registered", lambda: get(API + "hardware/nodes/node-01")["components"])
    import sqlite3
    def samples():
        from contextlib import closing
        with closing(sqlite3.connect(Path(work) / "test.sqlite")) as db:
            return db.execute("SELECT count(*) FROM measurements").fetchone()[0]
    wait("first telemetry", lambda: samples() > 0, 60)
    print("telemetry before the plan:", samples(), flush=True)
    # 1. The virtual scale is added through the component plan, as the UI does,
    # and the Node switches it on from the configuration.
    plan = get(API + "nodes/node-01/components/plan")
    components = plan["desired"]["components"] + [{"id": "scale-0", "model": "nau7802"}]
    code, body = call(API + "nodes/node-01/components/plan", {"components": components}, "PUT")
    assert code == 200, body
    code, body = call(API + "nodes/node-01/components/plan/apply", {"revision": body["revision"]})
    assert code in (200, 202), body
    # The plan sends the Node a whole configuration with the Hub's desired
    # reporting interval (300 s by default); keep this test at 10 s.
    # The simulator's pump is enabled the way the UI does it: a whole
    # configuration. Virtual hardware only.
    def enable_pump():
        code, body = call(API + "nodes/node-01/config", {"telemetry_interval_seconds": 10,
            "pump": {"ml_per_second": 8.2, "enabled": True, "run_limit_seconds": 20, "cooldown_seconds": 0},
            "tank": {"min_percent": 15}, "power": {"mode": "always_on"}}, "PUT")
        assert code < 300, body
    enable_pump()
    try:
        wait("scale readings", lambda: get(SCALE)["quality"] == "uncalibrated", 90)
    except AssertionError:
        plan = get(API + "nodes/node-01/components/plan")
        print("changes", json.dumps(plan.get("changes"))[:800], "sent", json.dumps(plan.get("sent"))[:400], "problem", plan.get("problem"), "rejection", plan.get("rejection"), flush=True)
        print("node", json.dumps([c["id"] + ":" + str(c.get("model")) for c in get(API + "hardware/nodes/node-01")["components"]]), flush=True)
        print("scale", json.dumps(get(SCALE))[:500], flush=True)
        import sqlite3
        with sqlite3.connect(Path(work) / "test.sqlite") as db:
            print("db", db.execute("SELECT kind, sensor_id, quality, origin, count(*) FROM measurements GROUP BY 1,2,3,4").fetchall(), flush=True)
            print("quarantine", [str(r)[:300] for r in db.execute("SELECT * FROM quarantined_messages ORDER BY rowid DESC LIMIT 3").fetchall()], flush=True)
            print("processed", db.execute("SELECT count(*) FROM processed_messages").fetchone(), flush=True)
        sub = sp.run(["wsl", "-e", "docker", "exec", os.environ["RHIZO_E2E_BROKER"], "mosquitto_sub", "-u", "rhizo-hub", "-P", env["RHIZO_HUB__MQTT__PASSWORD"], "-t", "rhizo/v1/nodes/node-01/#", "-v", "-W", "25"], capture_output=True, text=True)
        print("mqtt", "\n".join(l[:300] for l in sub.stdout.splitlines()[:12]), sub.stderr[:300], flush=True)
        for f in Path(work).glob("rhizo-hub-*.log"):
            print("hublog", "\n".join(l for l in f.read_text(errors="replace").splitlines() if "WARN" in l or "ERROR" in l)[-2500:], flush=True)
        for f in Path(work).glob("node-simulator-*.log"):
            print("simlog", f.read_text(errors="replace")[-2500:], flush=True)
        raise
    print("scale added through the plan", flush=True)
    # A test webhook, signed; alerts open after 4 s.
    hook, hooked, url = receiver(work)
    secret = secrets.token_hex(16)
    settings = get(API + "notifications/settings")["settings"]
    settings.update(webhook=dict(enabled=True, url=url, scope="local", auth="hmac"), delay_s=4)
    code, body = call(API + "notifications/settings", {"settings": settings, "webhook_secret": secret})
    assert code == 200, body
    # 2. Role and calibration: zero, a 1 kg reference, accept, verify.
    call(SIM + "state", {"scale_role": "generic"})
    code, _ = call(SCALE, {"role": "generic", "density": 1.0, "stability_g": 2.0}, "PUT")
    assert code == 200
    time.sleep(35)
    retry("zero", SCALE + "/zero", {})
    call(SIM + "state", {"scale_add_g": 1000.0})
    time.sleep(35)
    body = retry("reference", SCALE + "/reference", {"grams": 1000.0})
    assert body["preview"]["ok"], body
    body = retry("accept", SCALE + "/accept", previewed(body))
    assert body["calibrated"] and abs(body["mass"]["gross_g"] - 1000.0) < 2.0, body
    assert retry("verify", SCALE + "/verify", {"grams": 1000.0})["passed"], "verification"
    assert journal("scale.calibrated"), "calibration event"
    print("calibration and verification", flush=True)
    if os.environ.get("E2E_FROM") not in ("pump", "models"):
        # 3. Tare apart from calibration.
        body = retry("tare", SCALE + "/tare", {})
        assert abs(body["mass"]["net_g"]) < 2.0 and body["calibrated"], body
        print("tare", flush=True)
        # 4. A simulator restart keeps the Hub's calibration.
        call(SIM + "restart", {})
        time.sleep(35)
        assert get(SCALE)["calibrated"], "calibration survives a Node restart"
        print("restart", flush=True)
        # 5. Sensor failure and recovery; unstable readings.
        call(SIM + "fault", {"fault": "scale-unplugged"})
        wait("scale.unavailable", lambda: active("scale.unavailable"))
        # A simulated Node's alert stays in the Hub (ADR-034): the webhook is
        # configured and gets nothing. Delivery of a real Node's scale alert
        # is checked in the Hub test `a_scale_alert_reaches_a_webhook_receiver`.
        time.sleep(10)
        assert not hooked, hooked
        assert not [d for d in get(API + "notifications/deliveries") if d.get("channel") == "webhook"]
        print("simulated scale alert kept off the webhook", flush=True)
        call(SIM + "fault", {"fault": "scale-unplugged", "enabled": False})
        wait("scale back", lambda: not active("scale.unavailable"))
        call(SIM + "fault", {"fault": "scale-unstable"})
        wait("scale.unstable", lambda: active("scale.unstable"))
        call(SIM + "fault", {"fault": "scale-unstable", "enabled": False})
        wait("scale still", lambda: not active("scale.unstable"))
        print("failure, unstable and recovery", flush=True)
        # 6. Reservoir: the tank under the scale, low and refilled.
        call(SCALE + "/tare", None, "DELETE")
        call(SIM + "state", {"scale_add_g": -1000.0, "scale_role": "reservoir", "tank_percent": 60})
        code, _ = call(SCALE, {"role": "reservoir", "container_g": 640.0, "capacity_g": 2000.0, "density": 1.0, "low_water_g": 600.0, "stability_g": 2.0}, "PUT")
        assert code == 200
        time.sleep(35)
        call(SIM + "state", {"tank_percent": 20})
        wait("reservoir.low", lambda: active("reservoir.low"))
        call(SIM + "state", {"tank_percent": 95})
        wait("refill event", lambda: journal("reservoir.refilled"))
        wait("reservoir ok", lambda: not active("reservoir.low"))
        view = get(SCALE + "/reservoir?hours=1")["reservoir"]
        assert view["available"] and view["refills"], view
        print("reservoir low, refill and recovery", flush=True)
    if os.environ.get("E2E_FROM") != "models":
        # 7. A pump calibration weighed by the scale under a receiving container,
        # the dose check, and a run that moved no water.
        call(SCALE, {"role": "calibration", "container_g": 640.0, "density": 1.0, "stability_g": 2.0}, "PUT")
        # A restarted Node comes back with its pump off (fail closed); turn the
        # virtual pump on again as the owner would.
        enable_pump()
        call(SIM + "state", {"scale_role": "catch", "scale_empty_catch": True})
        time.sleep(35)
        def commands():
            from contextlib import closing
            with closing(sqlite3.connect(Path(work) / "test.sqlite")) as db:
                return db.execute("SELECT count(*) FROM commands").fetchone()[0]
        code, run = call(API + "nodes/node-01/commands/calibrate", {"run_seconds": 4})
        assert code in (200, 202), run
        cid = run["command_id"]
        finish(cid)
        time.sleep(35)
        body = retry("weighed run", API + "nodes/node-01/components/pump-0/calibration/runs", {"command_id": cid, "scale": "scale-0"})
        sample = body["draft"]["samples"][-1]
        assert sample["evidence"]["source"] == "scale" and sample["measured_ml"] > 1.0, sample
        wait("dose confirmed", lambda: any(c["outcome"] == "confirmed" for c in get(SCALE)["dose_checks"]))
        call(SIM + "fault", {"fault": "pump-no-delivery"})
        before = commands()
        code, run = call(API + "nodes/node-01/commands/calibrate", {"run_seconds": 4})
        assert code in (200, 202), run
        finish(run["command_id"])
        try:
            wait("not delivered", lambda: active("watering.not_delivered"), 150)
        except AssertionError:
            print("checks", json.dumps(get(SCALE)["dose_checks"])[:1500], flush=True)
            print("alerts", json.dumps(get(API + "alerts"))[:800], flush=True)
            print("command", json.dumps(get(API + "commands/" + run["command_id"]))[:800], flush=True)
            print("calibration", json.dumps(get(API + "nodes/node-01/components/pump-0/calibration").get("draft"))[:600], flush=True)
            raise
        time.sleep(6)
        assert commands() == before + 1, "a failed check sends no further command"
        call(SIM + "fault", {"fault": "pump-no-delivery", "enabled": False})
        print("weighed pump run, confirmed dose, missing delivery alert", flush=True)
        # 8. An unsteady scale during a run: inconclusive, never a verdict.
        call(SIM + "fault", {"fault": "scale-unstable"})
        code, run = call(API + "nodes/node-01/commands/calibrate", {"run_seconds": 4})
        finish(run["command_id"])
        wait("inconclusive", lambda: any(c["command_id"] == run["command_id"] and c["outcome"] == "inconclusive" for c in get(SCALE)["dose_checks"]), 700)
        call(SIM + "fault", {"fault": "scale-unstable", "enabled": False})
        print("inconclusive dose check", flush=True)
    # 9. Every model at once: channel B of the NAU7802 and a KIT0176 at 0x66,
    # with converter settings, through the plan; the kit calibrated by the
    # Hub, its CAL button recorded and checked, a changed load cell.
    plan = get(API + "nodes/node-01/components/plan")
    components = [c for c in plan["desired"]["components"] if c["id"] != "scale-0"] + [
        {"id": "scale-0", "model": "nau7802", "scale": {"gain": 128, "rate": 10, "ldo_mv": 3000, "load_cell": "sparkfun-tal220b"}},
        {"id": "scale-1", "model": "nau7802", "channel": 2, "scale": {"load_cell": "sparkfun-tal220b"}},
        {"id": "kit-1", "model": "kit0176", "address": 0x66},
    ]
    code, body = call(API + "nodes/node-01/components/plan", {"components": components}, "PUT")
    assert code == 200, body
    code, body = call(API + "nodes/node-01/components/plan/apply", {"revision": body["revision"]})
    assert code in (200, 202), body
    enable_pump()
    ids = lambda: {c["id"]: c.get("model") for c in get(API + "hardware/nodes/node-01")["components"]}
    wait("channel B and the kit", lambda: ids().get("scale-1") == "nau7802" and ids().get("scale-66") == "kit0176", 120)
    KIT = API + "nodes/node-01/scales/scale-66"
    wait("kit readings", lambda: get(KIT)["quality"] == "uncalibrated", 90)
    assert get(API + "nodes/node-01/scales/scale-1")["quality"] == "uncalibrated"
    assert get(KIT)["module"]["low_power"] is False
    call(SIM + "state", {"scale_id": "scale-66", "scale_role": "generic"})
    code, body = call(KIT, {"role": "generic", "density": 1.0, "stability_g": 2.0, "load_cell": "kit0176-cell", "platform_g": 90.0}, "PUT")
    assert code == 200, body
    time.sleep(25)
    retry("kit zero", KIT + "/zero", {})
    call(SIM + "state", {"scale_id": "scale-66", "scale_add_g": 500.0})
    time.sleep(25)
    code, body = call(KIT + "/reference", {"grams": 950.0})
    assert code == 400 and body["error"]["code"] == "reference_above_rated", body
    body = retry("kit reference", KIT + "/reference", {"grams": 500.0})
    body = retry("kit accept", KIT + "/accept", previewed(body))
    assert body["calibrated"] and abs(body["mass"]["gross_g"] - 500.0) < 2.0, body
    call(SIM + "state", {"scale_id": "scale-66", "scale_button": "calibrate"})
    wait("module button recorded", lambda: journal("scale.module_calibrated"), 90)
    wait("check asked for", lambda: active("scale.check_calibration"), 60)
    assert abs(get(KIT)["mass"]["gross_g"] - 500.0) < 2.0, "the Hub's calibration stays in use"
    assert retry("kit verify", KIT + "/verify", {"grams": 500.0})["passed"]
    wait("check closed", lambda: not active("scale.check_calibration"), 60)
    print("KIT0176: Hub calibration, module button recorded and checked", flush=True)
    NAU = SCALE
    code, _ = call(NAU, {"role": "calibration", "container_g": 640.0, "density": 1.0, "stability_g": 2.0, "load_cell": "adafruit-4541"}, "PUT")
    assert code == 200
    unit = get(NAU)["unit"]
    code, _ = call(NAU, {"role": "calibration", "container_g": 640.0, "density": 1.0, "stability_g": 2.0, "load_cell": "sparkfun-tal220b"}, "PUT")
    assert code == 200 and get(NAU)["unit"] == unit + 1 and not get(NAU)["calibrated"], get(NAU)
    print("channel B, converter settings and a changed load cell", flush=True)
    # 10. Replacement: the old calibration no longer applies.
    code, _ = call(API + "nodes/node-01/components/scale-0/replaced", {})
    assert code < 300
    assert not get(SCALE)["calibrated"]
    print("replacement", flush=True)
    # 11. Browser: the scale pages and the plan editor in four languages.
    with sync_playwright() as pl:
        browser = pl.chromium.launch(channel="chrome")
        for lang in ["ru", "en", "de", "es"]:
            words = catalog.words(lang)
            page = browser.new_page(locale=lang, viewport={"width": 1360, "height": 2400})
            page.route("**/*", lambda r: r.continue_() if r.request.url.startswith((UI, HOST + "19981/")) else r.abort())
            page.goto(UI + "#/hardware/nodes/node-01/components/scale-0/calibration")
            page.get_by_text(words["sc_calibrate"], exact=True).first.wait_for(timeout=15000)
            page.get_by_text(words["sc_tare_title"], exact=True).first.wait_for()
            page.screenshot(path=OUT / f"scale-{lang}.png", full_page=True)
            page.goto(UI + "#/hardware/nodes/node-01/components/scale-66/calibration")
            page.get_by_text(words["sc_module_buttons"], exact=False).first.wait_for(timeout=15000)
            page.get_by_text(words["sc_load_cell"], exact=False).first.wait_for()
            page.screenshot(path=OUT / f"kit0176-{lang}.png", full_page=True)
            page.evaluate("localStorage.setItem('rhizo-ui-advanced', '1')")
            page.goto(UI + "#/hardware/nodes/node-01/config")
            page.reload()
            page.get_by_text(words["sc_converter"], exact=True).first.wait_for(timeout=15000)
            page.screenshot(path=OUT / f"plan-{lang}.png", full_page=True)
            page.close()
        browser.close()
    print("browser", flush=True)
    for p in (node, hub, hook):
        p.terminate()
        p.wait(timeout=30)
    sp.run(["wsl", "-e", "pkill", "-f", "hook.py 19989"])
    print("scales e2e: all checks passed", flush=True)


def run():
    OUT.mkdir(parents=True, exist_ok=True)
    root = sp.check_output(["wsl", "-e", "wslpath", str(ROOT)], text=True).strip()
    broker = sp.Popen(["wsl", "-e", "bash", "-lc", 'cd "$1" && ./scripts/mqtt/test-broker.sh bash -c \'echo "$MQTT_PORT $RHIZO_TEST_BROKER_CONTAINER"; read -r done\'', "_", root],
                      stdin=sp.PIPE, stdout=sp.PIPE, text=True)
    processes = []
    try:
        port, container = broker.stdout.readline().split()
        port = int(port)
        os.environ["RHIZO_E2E_BROKER"] = container
        with tempfile.TemporaryDirectory() as work:
            def start(args, env):
                log = open(Path(work) / f"{Path(str(args[0])).stem}-{len(processes)}.log", "w")
                p = sp.Popen(args, cwd=work, env=env, stdout=log, stderr=sp.STDOUT)
                processes.append(p)
                return p
            env = {k: v for k, v in os.environ.items() if not k.startswith("RHIZO_")}
            passwords = dict(line.split("=", 1) for line in (ROOT / ".env").read_text().splitlines() if "=" in line and not line.startswith("#"))
            env.update(RHIZO_HUB__MQTT__BROKER_URL=f"mqtt://127.0.0.1:{port}", RHIZO_HUB__MQTT__PASSWORD=passwords["RHIZO_HUB__MQTT__PASSWORD"],
                       RHIZO_SIMULATOR__PASSWORD=passwords["RHIZO_NODE_01_PASSWORD"], RHIZO_HUB__STORAGE__PATH="test.sqlite",
                       RHIZO_HUB__INGEST__ENABLED="false", RHIZO_HUB__API__BIND="127.0.0.1:19981",
                       RHIZO_HUB__CONTROL__PUMP_NODES='["node-01"]',
                       RHIZO_HUB__API__CORS_ALLOWED_ORIGINS=json.dumps([UI.rstrip("/")]))
            start(["python", "-m", "http.server", "19983", "--bind", "127.0.0.1", "--directory", ROOT / "ui/rhizo-ui/dist"], os.environ)
            try:
                check(start, env, work)
            finally:
                for p in processes:
                    if p.poll() is None:
                        p.terminate()
                        p.wait()
    finally:
        broker.communicate("done\n", timeout=15)


if __name__ == "__main__":
    run()
