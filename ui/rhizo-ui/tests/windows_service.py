"""Read-only smoke test of the persistent dashboard against existing Edge data."""
from playwright.sync_api import expect, sync_playwright

ORIGIN = "http://127.0.0.1:18081"


def check(browser):
    page = browser.new_page()
    requests, errors = [], []
    page.on("request", lambda request: requests.append(request))
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(ORIGIN)
    expect(page.locator("article").first).to_be_visible(timeout=15000)
    device = page.locator("select").input_value()
    assert device
    # Use the same origin and the selected stream to check real persisted history.
    path = f"{ORIGIN}/api/v1/devices/{device}"
    response = page.request.get(path + "/measurements/history?minutes=60")
    assert response.ok, response.status
    rows = response.json()["measurements"]
    if any(r["origin"] == "live" and r["quality"] in ("ok", "uncalibrated")
           and r["value"] is not None for r in rows):
        expect(page.locator("svg path").first).to_be_attached()
    print(device, page.locator("strong").all_inner_texts(),
          len(rows), "history rows,", page.locator("svg path").count(), "charts")
    assert not errors, errors
    # Browser extensions may issue unrelated traffic. Check every API request
    # and every method sent to the dashboard, including static asset requests.
    api = [r for r in requests if "/api/" in r.url]
    assert api and all(r.url.startswith(ORIGIN + "/api/v1/devices") for r in api)
    assert all(r.method == "GET" for r in requests if r.url.startswith(ORIGIN + "/"))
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
