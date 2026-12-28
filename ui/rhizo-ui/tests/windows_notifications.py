"""Run with the dashboard built for http://127.0.0.1:19981. Throwaway broker only."""
import json
import sqlite3
import secrets
from urllib.parse import urlencode
import os
from pathlib import Path
import subprocess as sp
import tempfile
import time
from urllib.request import urlopen, Request
from playwright.sync_api import expect, sync_playwright
import catalog

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "local/evidence/notifications"
HOST = "http://127.0.0.1:"
API = HOST + "19981/api/v1/"
SIM = HOST + "19982/sim/"
UI = HOST + "19983/"


def request(url, data=None):
    body = json.dumps(data).encode() if data is not None else None
    with urlopen(Request(url, body, {"Content-Type": "application/json"}), timeout=3) as r:
        return json.loads(r.read() or b"null")


def wait(check):
    for _ in range(60):
        try:
            if check():
                return
        except OSError:
            pass
        time.sleep(.5)
    raise AssertionError("timed out waiting for " + str(check))


def cloud_fixture(start, env, work, postgres):
    import uuid

    token = secrets.token_hex(24)
    base = HOST + "19984"
    env.update(RHIZO_HUB__CLOUD__ENABLED="true", RHIZO_HUB__CLOUD__TOKEN=token,
               RHIZO_HUB__CLOUD__PLAIN_HTTP_ON_LOCAL_NETWORK="true",
               RHIZO_HUB__CLOUD__BASE_URL=base)
    port, password = postgres
    config = dict(env, RHIZO_CLOUD__DATABASE_URL=f"postgres://postgres:{password}@127.0.0.1:{port}/postgres",
                  RHIZO_CLOUD__API_TOKEN=token, RHIZO_CLOUD__BIND="127.0.0.1:19984")
    api = start([ROOT / "target/debug/cloud-api.exe"], config)
    wait(lambda: api.poll() is None and urlopen(base + "/health/ready", timeout=1).status == 200)

    def call(path, body=None, hub="home-01"):
        data = json.dumps(body).encode() if body else None
        headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json"}
        with urlopen(Request(base + "/api/v1/hubs/" + hub + "/" + path, data, headers), timeout=3) as r:
            return json.loads(r.read())

    events = [dict(kind="observer.event", occurred_at="2026-01-01T00:00:00Z",
                   event_id=str(uuid.uuid4()), payload=dict(schema_version=1, episode="same",
                   revision=n, stage=s, kind="pump.fault." + s)) for n, s in
              [(10, "resolved"), (2, "acknowledged"), (1, "active")]]
    for hub, batch in [("fixture-a", events), ("fixture-b", events[1:])]:
        for expected in ["accepted", "duplicate"]:
            results = call("events", {"events": batch}, hub)["results"]
            assert all(r["status"] == expected for r in results)
        assert call("alerts", hub=hub)["items"][0]["payload"]["stage"] == batch[0]["payload"]["stage"]
        assert len(call("journal", hub=hub)["items"]) == len(batch)
    print("Cloud ordering, isolation and replay", flush=True)
    return call, api, config


def bench_fixture(work, env):
    from http.server import BaseHTTPRequestHandler, HTTPServer
    import threading

    stamp = "2026-01-01T00:00:00Z"
    fixtures = {"/api": {"trial": "rev1"},
                "/api/files/trial": {"revision": "rev1", "diagram": {"updatedAt": stamp,
                                    "steps": [{"completed": True}]}},
                "/api/measurements?kind=diagram": [dict(id="sample", measuredAt=stamp, origin="instrument",
                    source=dict(kind="diagram", id="trial", revision="rev1"), step=dict(index=1),
                    unit="V", value=5.5, verdict="fail", series=dict(startedAt=stamp, status="complete",
                    frames=["ignore-raw"], stats=dict(function="DCV", evidenceOk=True))),
                # Old history with an identifier the Hub cannot accept: kept, not lost.
                dict(id="broken", measuredAt=stamp, origin="manual", source=dict(kind="diagram",
                    id="bad id!", revision="rev1"), step=dict(index=1), unit="V", value=1.0)]}

    class Fixture(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path not in fixtures:
                return self.send_error(404)
            self.send_response(200)
            self.end_headers()
            self.wfile.write(json.dumps(fixtures[self.path]).encode())

        def log_message(self, *_):
            pass

    with HTTPServer(("127.0.0.1", 0), Fixture) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        Path(work, "empty.json").write_text("{}")
        Path(work, "evidence.json").write_text(json.dumps({"trial": {"rev1": {
            "1": {"unit": "V", "range": [4, 5], "component": "rail"}}}}))
        def bridge(hub):
            return sp.run([ROOT / "target/debug/rhizo-wiring-sync.exe", "--once", "--bench",
                           HOST + str(server.server_port), "--hub", hub, "--links",
                           "empty.json", "--catalog", "empty.json"], cwd=work, env=env,
                          capture_output=True, timeout=15)
        try:
            # The Hub is unreachable: the bridge fails and sends nothing.
            assert bridge(HOST + "19989").returncode != 0, "unreachable Hub"
            assert not request(API + "journal?category=bench")["items"]
            # First run, then restarts that restore the position from the Hub.
            for _ in range(3):
                assert bridge(HOST + "19981").returncode == 0, "wiring fixture"
        finally:
            server.shutdown()
    parked = [r for r in request(API + "journal/unprocessed") if r["source"] == "bench"]
    assert parked and all(r["state"] == "parked" and r["reason"] == "invalid_entry" for r in parked), parked
    assert len({r["kind"] for r in parked}) == len(parked), "one record per entry, not per run"
    assert not [n for n in request(API + "notifications")["items"] if n["kind"].startswith("bench")]
    items = request(API + "journal?category=bench")["items"]
    assert sorted(e["kind"].split(".")[1] for e in items) == sorted([
        "started", "step", "completed", "measuring", "measurement", "failed", "outside"])
    assert "ignore-raw" not in json.dumps(items)
    print("Bench Wiring and P4390 fixture", flush=True)


def providers(start, env, work, broker):
    """Webhook to a private address in WSL, SMTP without TLS, Home Assistant
    discovery on the throwaway broker. No real message leaves this computer."""
    import hashlib
    import hmac
    import socket
    import threading
    secret = secrets.token_hex(16)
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
    receiver = sp.Popen(["wsl", "-e", "python3", sp.check_output(["wsl", "-e", "wslpath", str(hook)], text=True).strip(), "19988"],
                        stdout=sp.PIPE, text=True)
    lines = []
    threading.Thread(target=lambda: [lines.append(json.loads(l)) for l in receiver.stdout], daemon=True).start()
    # SMTP that offers no STARTTLS: the Hub must refuse to send in the clear.
    smtp = socket.socket()
    smtp.bind(("127.0.0.1", 0))
    smtp.listen()
    seen = []
    def serve():
        while True:
            try:
                c, _ = smtp.accept()
            except OSError:
                return
            f = c.makefile("rwb")
            f.write(b"220 plain\r\n"); f.flush()
            for line in f:
                seen.append(line.decode().strip())
                f.write(b"250 ok\r\n" if line.startswith(b"EHLO") else b"502 no\r\n"); f.flush()
                if line.startswith(b"STARTTLS"):
                    break
            c.close()
    threading.Thread(target=serve, daemon=True).start()
    settings = request(API + "notifications/settings")["settings"]
    settings.update(webhook=dict(enabled=True, url=f"http://{wsl_ip}:19988/hook", scope="local", auth="hmac"),
                    email=dict(enabled=True, host="127.0.0.1", port=smtp.getsockname()[1], security="starttls",
                               username="", **{"from": "hub@example.test"}, to=["owner@example.test"]),
                    home_assistant=dict(enabled=True, prefix="homeassistant"))
    request(API + "notifications/settings", {"settings": settings, "webhook_secret": secret})
    answer = json.dumps(request(API + "notifications/settings"))
    assert secret not in answer and '"webhook_secret": true' in answer
    request(API + "notifications/test", {"channel": "webhook"})
    wait(lambda: lines)
    got = lines[0]
    h = {k.lower(): v for k, v in got["headers"].items()}
    expected = hmac.new(secret.encode(), f"{h['x-rhizo-timestamp']}.".encode() + got["body"].encode(), hashlib.sha256).hexdigest()
    assert h["x-rhizo-signature"] == "sha256=" + expected
    body = json.loads(got["body"])
    assert body["schema_version"] == 1 and body["kind"] == "hub.test" and secret not in got["body"]
    print("webhook signed delivery to a private address", flush=True)
    request(API + "notifications/test", {"channel": "email"})
    wait(lambda: any(d["channel"] == "email" and d["status"] == "failed" for d in request(API + "notifications/deliveries")))
    assert "STARTTLS" in seen and not any(l.startswith(("MAIL", "AUTH", "DATA")) for l in seen), seen
    print("SMTP refuses a server without TLS", flush=True)
    # Home Assistant: retained discovery on the test broker, then removal.
    container, password = broker
    def retained():
        out = sp.run(["wsl", "-e", "docker", "exec", container, "mosquitto_sub", "-u", "rhizo-hub", "-P", password,
                      "-t", "homeassistant/#", "-v", "-W", "3"], capture_output=True, text=True).stdout
        return [l for l in out.splitlines() if l.strip()]
    wait(lambda: any("/config " in l and "_critical" in l for l in retained()))
    configs = retained()
    assert not any("command_topic" in l for l in configs), "read only"
    assert not any("node_01" in l for l in configs), "a simulated Node is not offered"
    settings = request(API + "notifications/settings")["settings"]
    settings["home_assistant"]["enabled"] = False
    settings["webhook"]["enabled"] = False
    settings["email"]["enabled"] = False
    request(API + "notifications/settings", {"settings": settings})
    wait(lambda: not retained())
    print("Home Assistant discovery and removal", flush=True)
    receiver.terminate()
    smtp.close()


def check(start, env, work, postgres, broker):
    cloud, remote, config = cloud_fixture(start, env, work, postgres)
    def hub():
        return start([ROOT / "target/debug/rhizo-hub.exe"], env)

    def simulator():
        return start([ROOT / "target/debug/node-simulator.exe", "--node-id", "node-01",
                      "--broker", env["RHIZO_HUB__MQTT__BROKER_URL"], "--control-port", "19982",
                      "--telemetry-interval", "10", "--no-noise", "--state-file", "sim.json"], env)

    def active(kind):
        return any(v["kind"] == kind and v["state"] != "resolved" for v in request(API + "alerts"))

    server = hub()
    wait(lambda: request(API + "notifications")["unread"] == 0)
    wait(lambda: any(i["payload"]["kind"] == "hub.started" for i in cloud("journal")["items"]))
    bench_fixture(work, env)
    remote.terminate()
    remote.wait()
    providers(start, env, work, broker)
    revision = request(API + "notifications/settings")["settings"]["revision"]
    request(API + "notifications/settings", {"settings": {"revision": revision, "delay_s": 4}})
    start(["python", "-m", "http.server", "19983", "--bind", "127.0.0.1",
           "--directory", ROOT / "ui/rhizo-ui/dist"], os.environ)
    node = simulator()
    wait(lambda: request(API + "journal?node_id=node-01")["items"])
    print("registered", flush=True)
    wait(lambda: request(SIM + "state"))
    request(SIM + "fault", {"fault": "duplicate:1"})
    request(SIM + "state", {"leak": "detected", "tank_percent": 0, "moisture_vwc": 32})
    wait(lambda: active("safety.leak"))
    assert all(v["simulated"] for v in request(API + "alerts") if v["node_id"])
    wait(lambda: active("tank.empty"))
    assert len([a for a in request(API + "alerts") if a["kind"] == "safety.leak"]) == 1
    print("leak", flush=True)
    server.terminate()
    server.wait()
    hub()
    wait(lambda: active("safety.leak"))
    start([ROOT / "target/debug/cloud-api.exe"], config)
    wait(lambda: len([i for i in cloud("journal")["items"] if i["payload"]["kind"] == "hub.started"]) >= 2)
    synced = cloud("journal")
    assert "bench." not in json.dumps(synced), [i for i in synced["items"] if "bench." in json.dumps(i)][:3]
    print("restart and Cloud catch-up", flush=True)
    # Paged reads across equal timestamps, including correlation and simulation.
    first = request(API + "journal?limit=2")
    last = first["items"][-1]
    second = request(API + "journal?" + urlencode(dict(before=last["occurred_at"], cursor=last["id"])))
    assert not {x["id"] for x in first["items"]}.intersection(x["id"] for x in second["items"])
    assert request(API + "journal?simulated=true&category=safety")["items"]
    assert not request(API + "journal?simulated=false&category=safety")["items"]
    assert not request(API + "journal?plant_id=absent")["items"]
    with urlopen(API + "journal?format=csv&component_id=leak-0") as response:
        assert b"safety.leak.active" in response.read()
    with sync_playwright() as pl:
        browser = pl.chromium.launch(channel="chrome")
        page = browser.new_page(locale="ru-RU", viewport={"width": 1360, "height": 900})
        errors = []
        page.on("pageerror", lambda e: errors.append(type(e).__name__))
        def isolated(route):
            if route.request.url.startswith((UI, HOST + "19981/")):
                route.continue_()
            else:
                route.abort()
        page.route("**/*", isolated)
        page.goto(UI + "#/notifications")
        page.set_default_timeout(12000)
        current = page.locator("header .tabs a[aria-current]")
        expect(current).to_have_attribute("href", "#/notifications")
        page.locator('header a[href="#/hardware"]').click()
        expect(current).to_have_attribute("href", "#/hardware")
        page.locator('header a[href="#/notifications"]').click()
        expect(current).to_have_attribute("href", "#/notifications")
        page.locator("article.notice-row").first.wait_for()
        page.screenshot(path=OUT / "alerts.png")
        page.get_by_text("Подтвердить просмотр", exact=True).first.click()
        wait(lambda: any(v["state"] == "acknowledged" for v in request(API + "alerts")))
        page.get_by_text("Входящие", exact=True).click()
        page.get_by_text("Прочитать все", exact=True).click()
        wait(lambda: request(API + "notifications")["unread"] == 0)
        page.get_by_text("Журнал событий", exact=True).first.click()
        page.locator(".notice-entry").first.wait_for()
        page.screenshot(path=OUT / "journal.png")
        page.get_by_text("Настройки доставки", exact=True).click()
        page.locator("input[type=password]").first.wait_for()
        page.screenshot(path=OUT / "settings.png")
        page.get_by_text("Добавить правило", exact=True).click()
        page.locator(".notice-rule").first.scroll_into_view_if_needed()
        page.screenshot(path=OUT / "rules.png")
        page.get_by_text("Удалить правило", exact=True).click()
        # Disabled channel, throwaway random syntax fixture.
        marker = "0:" + secrets.token_urlsafe(32)
        page.locator("input[type=password]").first.fill(marker)
        page.get_by_text("Сохранить", exact=True).first.click()
        wait(lambda: request(API + "notifications/settings")["configured"])
        assert marker not in json.dumps(request(API + "notifications/settings"))
        assert marker not in json.dumps(request(API + "journal"))
        with sqlite3.connect(Path(work) / "test.sqlite") as db:
            assert not db.execute("SELECT COUNT(*) FROM audit_log WHERE instr(body,?)", (marker,)).fetchone()[0]
        db.close()
        assert not [d for d in request(API + "notifications/deliveries") if d["channel"] == "telegram"]
        assert not errors, errors
        for lang in ["ru", "en", "de", "es"]:
            words = catalog.words(lang)
            other = browser.new_page(locale=lang, viewport={"width": 1360, "height": 2200})
            other.route("**/*", isolated)
            other.goto(UI + "#/notifications")
            other.locator("article.notice-row").first.wait_for()
            assert other.locator("html").get_attribute("lang") == lang
            other.get_by_text(words["notice_rules"], exact=True).click()
            for key in ["notice_email_title", "notice_webhook_title", "notice_ha_title", "notice_test_email"]:
                other.get_by_text(words[key]).first.wait_for()
            other.screenshot(path=OUT / f"channels-{lang}.png", full_page=True)
            other.get_by_text(words["notice_journal"], exact=True).first.click()
            other.get_by_text(words["notice_unprocessed"], exact=True).wait_for()
            other.close()
        browser.close()
    print("browser", flush=True)
    request(SIM + "state", {"leak": "clear", "tank_percent": 80})
    wait(lambda: not active("safety.leak") and not active("tank.empty"))
    request(SIM + "fault", {"fault": "unplugged-soil"})
    wait(lambda: active("component.fault"))
    request(SIM + "fault", {"fault": "unplugged-soil", "enabled": False})
    wait(lambda: not active("component.fault"))
    assert request(API + "journal?component_id=soil-1&node_id=node-01")["items"]
    print("sensor recovery", flush=True)
    node.kill()
    node.wait()
    wait(lambda: active("node.offline"))
    simulator()
    wait(lambda: not active("node.offline"))
    print("recovery, disconnect and reconnect", flush=True)


def run():
    ports = sp.check_output(["netstat", "-ano"]).decode(errors="ignore")
    assert not any(f":{port} " in line for port in range(19981, 19985)
                   for line in ports.splitlines() if "LISTENING" in line), "test port busy"
    OUT.mkdir(parents=True, exist_ok=True)
    root = sp.check_output(["wsl", "-e", "wslpath", str(ROOT)], text=True).strip()
    broker = sp.Popen(["wsl", "-e", "bash", "-lc",
                       'cd "$1" && ./scripts/mqtt/test-broker.sh bash -c \'echo "$MQTT_PORT $RHIZO_TEST_BROKER_CONTAINER"; read -r done\'',
                       "_", root], stdin=sp.PIPE, stdout=sp.PIPE, text=True)
    processes = []
    container = None
    try:
        port, container_name = broker.stdout.readline().split()
        port = int(port)
        assert 1024 < port <= 65535 and port != 1883
        db_password = secrets.token_hex(20)
        docker = ["wsl", "-e", "docker"]
        container = sp.check_output(docker + ["run", "--rm", "-d", "-e", "POSTGRES_PASSWORD",
                                    "-p", "127.0.0.1::5432", "postgres:16-alpine"],
                                    env=dict(os.environ, POSTGRES_PASSWORD=db_password, WSLENV="POSTGRES_PASSWORD"), text=True).strip()
        db_port = sp.check_output(docker + ["port", container, "5432"], text=True).strip().split(":")[-1]
        wait(lambda: sp.run(docker + ["exec", container, "pg_isready", "-h", "127.0.0.1", "-U", "postgres"],
                            capture_output=True).returncode == 0)
        with tempfile.TemporaryDirectory() as work:
            def start(args, env):
                p = sp.Popen(args, cwd=work, env=env, stdout=sp.DEVNULL, stderr=sp.DEVNULL)
                processes.append(p)
                return p

            env = {k: v for k, v in os.environ.items() if not k.startswith("RHIZO_")}
            passwords = dict(line.split("=", 1) for line in (ROOT / ".env").read_text().splitlines()
                             if "=" in line and not line.startswith("#"))
            env.update(RHIZO_HUB__MQTT__BROKER_URL=f"mqtt://127.0.0.1:{port}",
                       RHIZO_HUB__MQTT__PASSWORD=passwords["RHIZO_HUB__MQTT__PASSWORD"],
                       RHIZO_SIMULATOR__PASSWORD=passwords["RHIZO_NODE_01_PASSWORD"],
                       RHIZO_HUB__STORAGE__PATH="test.sqlite", RHIZO_HUB__INGEST__ENABLED="false",
                       RHIZO_HUB__API__BIND="127.0.0.1:19981",
                       RHIZO_HUB__API__CORS_ALLOWED_ORIGINS=json.dumps([UI.rstrip("/")]))
            try:
                check(start, env, work, (db_port, db_password),
                      (container_name, passwords["RHIZO_HUB__MQTT__PASSWORD"]))
            finally:
                for p in processes:
                    if p.poll() is None:
                        p.terminate()
                        p.wait()
    finally:
        if container:
            sp.run(docker + ["stop", container], check=True, stdout=sp.DEVNULL)
        broker.communicate("done\n", timeout=15)


if __name__ == "__main__":
    run()
