"""Run in Windows Python against demo.sh in WSL. Uses installed Chrome."""
import sys
from playwright.sync_api import expect, sync_playwright

EDGE = "http://127.0.0.1:18080"


def check_origin(browser, origin):
    page = browser.new_page()
    errors, requests, responses = [], [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.on("console", lambda msg: errors.append(msg.text) if "CORS" in msg.text else None)
    page.on("request", lambda r: requests.append(r) if r.url.startswith(EDGE) else None)
    page.on("response", lambda r: responses.append(r) if r.url.startswith(EDGE) else None)
    page.goto(origin)
    expect(page.locator("select")).to_have_value("monitor-sim")
    expect(page.locator("article")).to_have_count(3)
    for card, unit in zip(page.locator("article").all(), ["%", "°C", "µS/cm"]):
        expect(card).to_contain_text("Simulator")
        expect(card.locator("strong")).to_contain_text(unit)
        expect(card.locator("svg path")).to_have_count(1)
    page.get_by_role("button", name="15 min").click()
    expect(page.locator("svg path")).to_have_count(3)
    assert any("history?minutes=15" in r.url for r in responses)
    if origin == "http://localhost:18081":
        # Observe a full automatic refresh without clicking another control.
        page.wait_for_event("response", predicate=lambda r: "history?minutes=15" in r.url, timeout=16000)
        expect(page.locator("svg path")).to_have_count(3)
    assert all(r.method == "GET" and "/api/v1/devices" in r.url for r in requests)
    for response in responses:
        assert response.status == 200, response.url
        assert response.headers.get("access-control-allow-origin") == origin, response.url
    assert not errors, errors
    print(origin, page.locator("strong").all_inner_texts())
    page.close()


def check_diagnostics(browser):
    page = browser.new_page()
    # Simulate the old allowlist while leaving the liveness endpoint reachable.
    page.route(EDGE + "/api/v1/devices", lambda route: route.fulfill(
        json={"devices": []},
        headers={"Access-Control-Allow-Origin": "http://127.0.0.1:18081"},
    ))
    page.goto("http://localhost:18081/")
    expect(page.get_by_role("status")).to_contain_text("Check CORS for http://localhost:18081")
    page.route(EDGE + "/**", lambda route: route.abort("connectionrefused"))
    page.reload()
    expect(page.get_by_role("status")).to_contain_text("Cannot connect to " + EDGE)
    page.close()


if __name__ == "__main__":
    if sys.platform != "win32":
        sys.exit("Run this test in Windows Python with the demo running in WSL.")
    with sync_playwright() as pl:
        chrome = pl.chromium.launch(channel="chrome")
        try:
            for host in ("localhost", "127.0.0.1"):
                check_origin(chrome, f"http://{host}:18081")
            check_diagnostics(chrome)
            # A different origin must have no read permission on the demo API.
            response = pl.request.new_context().get(
                EDGE + "/api/v1/devices", headers={"Origin": "http://localhost:18082"}
            )
            assert response.ok and "access-control-allow-origin" not in response.headers
        finally:
            chrome.close()
