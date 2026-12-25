"""Offline and sleep regression using an isolated Chrome or WebView2 test profile."""
import argparse
import re
from playwright.sync_api import expect, sync_playwright
from windows_interaction import CORS, DAY, Hub, KINDS, MIN, T0, click, iso, pressed, settle, utc_ms, value, prefer


class OfflineHub(Hub):
    """Keep the same stored samples while changing only the registry and Hub clock."""

    def __init__(self):
        super().__init__()
        self.age = 0
        self.node = self.nodes[1]
        self.timeline = None

    def handle(self, route):
        url = route.request.url
        if self.mode != "down" and "/nodes/node-b/" in url:
            if url.endswith("/latest"):
                rows = [{"sensor_id": "soil-1", "point": "soil-1", "kind": k,
                         "value": value(k, T0), "unit": unit, "quality": "uncalibrated",
                         "received_at": iso(T0), "age_seconds": self.age / 1000}
                        for k, (unit, _) in KINDS.items()]
                return route.fulfill(json={"measurements": rows}, headers=CORS)
            if "/timeline?" in url:
                self.timeline = url.split("?")[1]
        return super().handle(route)

    def series(self, name, start, end, now):
        if name == "node-b" and self.age and "minutes" in self.queries[-1][2]:
            start, end = start + self.age, end + self.age
        return super().series(name, start, end, now + self.age)


def run(page, url):
    hub, errors = OfflineHub(), []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.route(re.compile(r".*/(api/v1/(nodes|event-types|storage|hub)|health/live).*"), hub.handle)
    page.add_init_script("localStorage.setItem('rhizo-ui-language','en')")
    page.goto(url)
    settle(page)
    page.select_option("#node", "node-b")
    click(page, "6 hours")
    prefer(page, "refresh", "5")
    state = page.locator(".status .badge.state")
    paths = page.locator("path.line[d^=M]")
    expect(state).to_have_text("Online")
    expect(paths).to_have_count(3)
    values = page.locator(".value").all_inner_texts()

    # A shutdown or MQTT last will can replace the capability snapshot.
    hub.node.update(status="offline", connectivity="isolated", firmware_version=None, sensors=[])
    expect(state).to_have_text("Offline", timeout=16000)
    expect(paths).to_have_count(3)
    hub.age = 5 * DAY
    hub.node.update(stale=True, sample_age_seconds=hub.age / 1000)
    page.reload()
    settle(page)
    expect(page.locator("#node")).to_have_value("node-b")
    expect(page.locator("#node option")).to_have_count(len(hub.nodes))
    assert pressed(page) == ["6h"]
    # A preset keeps meaning the present: it stays empty and says so.
    notice = page.locator(".banner.info")
    expect(notice).to_contain_text("No measurements in this range")
    assert hub.queries[-1][2] == {"minutes": "360"} and "minutes=360" in hub.timeline
    page.get_by_role("button", name="Show the last data").click()
    settle(page)
    expect(notice).to_have_count(0)
    expect(paths).to_have_count(3)
    assert pressed(page) == ["Custom"]
    query = hub.queries[-1][2]
    assert utc_ms(query["end"]) - utc_ms(query["start"]) == 360 * MIN
    assert T0 <= utc_ms(query["end"]) <= T0 + 1 and "start=" in hub.timeline
    assert page.locator(".value").all_inner_texts() == values
    expect(page.locator(".card").first).to_contain_text("5 d")
    expect(page.locator(".card").first).to_contain_text("Stale")
    click(page, "7 days")
    assert hub.queries[-1][2] == {"minutes": "10080"}
    expect(notice).to_have_count(0)
    expect(paths).to_have_count(3)
    assert page.locator(".gap").count() >= 3

    hub.node.update(connectivity="sleeping", expected_wake_at=iso(T0 + 6 * DAY))
    click(page, "1 hour")
    expect(state).to_have_text("Sleeping")
    expect(page.locator(".wake")).to_contain_text("Next wake expected")
    expect(page.locator(".status .bad")).to_have_count(0)
    # The last hour of the present is empty five days after the last sample.
    expect(notice).to_be_visible()
    expect(paths).to_have_count(0)
    hub.mode = "down"
    expect(state).to_contain_text("Unknown", timeout=15000)
    expect(page.locator(".banner").first).to_contain_text("Retrying")
    expect(notice).to_be_visible()
    hub.mode = "ok"
    hub.node.update(status="online", connectivity="connected", expected_wake_at=None)
    expect(state).to_have_text("Stale", timeout=15000)
    hub.age = 0
    hub.node.update(stale=False, sample_age_seconds=0)
    expect(state).to_have_text("Online", timeout=15000)
    expect(notice).to_have_count(0)
    expect(page.locator(".wake")).to_have_count(0)
    expect(paths).to_have_count(3)
    assert hub.queries[-1][2] == {"minutes": "60"}
    assert paths.first.get_attribute("d").count("M") >= 2
    assert not errors and not hub.unsafe and not hub.writes, errors
    print("ok shutdown, disconnect, five days offline, reload, sleep, API outage, stale, reconnect")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--url", default="http://127.0.0.1:18081/")
    parser.add_argument("--cdp", help="WebView2 debugging address in a disposable profile")
    args = parser.parse_args()
    with sync_playwright() as pl:
        if args.cdp:
            page = pl.chromium.connect_over_cdp(args.cdp).contexts[0].pages[0]
            run(page, page.url)
        else:
            chrome = pl.chromium.launch(channel="chrome")
            run(chrome.new_page(), args.url)
            chrome.close()
