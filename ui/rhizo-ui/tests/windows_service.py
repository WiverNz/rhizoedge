"""Read-only smoke test of the persistent dashboard against existing Edge data."""
import os
from playwright.sync_api import expect, sync_playwright

ORIGIN = os.environ.get("RHIZO_TEST_ORIGIN", "http://127.0.0.1:18081")


def check(browser):
    page = browser.new_page()
    requests, errors = [], []
    page.on("request", lambda request: requests.append(request))
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(ORIGIN)
    expect(page.locator(".card .value").first).to_be_visible(timeout=15000)
    device = page.locator("#device").input_value()
    assert device
    # Use the same origin and the selected stream to check real persisted history.
    path = f"{ORIGIN}/api/v1/devices/{device}"
    response = page.request.get(path + "/measurements/history?minutes=60")
    assert response.ok, response.status
    rows = response.json()["measurements"]
    if any(r["origin"] == "live" and r["quality"] in ("ok", "uncalibrated")
           and r["value"] is not None for r in rows):
        expect(page.locator(".plot path[d^=M]").first).to_be_attached(timeout=15000)
    print(device, page.locator(".value").all_inner_texts(),
          len(rows), "history rows,", page.locator(".chart").count(), "charts")
    assert not errors, errors
    # Browser extensions may issue unrelated traffic. Check every API request
    # and every method sent to the dashboard, including static asset requests.
    api = [r for r in requests if "/api/" in r.url]
    assert api and all(r.url.startswith((ORIGIN + "/api/v1/devices", ORIGIN + "/api/v1/event-types")) for r in api)
    assert all(r.method == "GET" for r in requests if r.url.startswith(ORIGIN + "/"))
    # An Edge without these routes answers 404. Caddy must still pass them on.
    for route in ("series", "export"):
        status = page.request.get(f"{path}/measurements/{route}?minutes=5").status
        assert status in (200, 404), (route, status)
        print(route, "available" if status == 200 else "needs a newer Edge")
    # Device details exist on Edge but are outside the monitor allowlist.
    assert page.request.get(path).status == 404
    assert page.request.fetch(ORIGIN + "/api/v1/devices", method="OPTIONS").status == 405
    page.close()


if __name__ == "__main__":
    with sync_playwright() as pl:
        chrome = pl.chromium.launch(channel="chrome")
        try:
            check(chrome)
        finally:
            chrome.close()
