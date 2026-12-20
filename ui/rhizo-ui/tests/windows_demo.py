"""Run in Windows Python against demo.sh in WSL. Uses installed Chrome."""
import os
import sys
from playwright.sync_api import expect, sync_playwright

EDGE = os.environ.get("RHIZO_TEST_EDGE", "http://127.0.0.1:18080")
PORT = os.environ.get("RHIZO_TEST_PORT", "18081")

# Plots with at least one sample.
DRAWN = ".plot svg:has(path[d^=M])"


def check_origin(browser, origin):
    page = browser.new_page(locale="en-US")
    errors, requests, responses = [], [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.on("console", lambda msg: errors.append(msg.text) if "CORS" in msg.text else None)
    page.on("request", lambda r: requests.append(r) if r.url.startswith(EDGE) else None)
    page.on("response", lambda r: responses.append(r) if r.url.startswith(EDGE) else None)
    page.goto(origin)
    expect(page.locator("#device")).to_have_value("monitor-sim")
    expect(page.locator(".card")).to_have_count(3)
    for card, unit in zip(page.locator(".card").all(), ["%", "°C", "µS/cm"]):
        expect(card).to_contain_text("Simulator")
        expect(card.locator(".value")).to_contain_text(unit)
    with page.expect_response(lambda r: "series?minutes=15" in r.url):
        page.get_by_role("button", name="15 minutes").click()
    expect(page.locator(DRAWN)).to_have_count(3)
    if origin.startswith("http://localhost"):
        # Observe a full automatic refresh without clicking another control.
        page.wait_for_event("response", predicate=lambda r: "series?minutes=15" in r.url, timeout=16000)
        expect(page.locator(DRAWN)).to_have_count(3)
    assert all(r.method == "GET" and "/api/v1/devices" in r.url for r in requests)
    for response in responses:
        assert response.status == 200, response.url
        assert response.headers.get("access-control-allow-origin") == origin, response.url
    assert not errors, errors
    print(origin, page.locator(".value").all_inner_texts())
    page.close()


def check_diagnostics(browser):
    page = browser.new_page(locale="en-US")
    # Simulate the old allowlist while leaving the liveness endpoint reachable.
    page.route(EDGE + "/api/v1/devices", lambda route: route.fulfill(
        json={"devices": []},
        headers={"Access-Control-Allow-Origin": f"http://127.0.0.1:{PORT}"},
    ))
    page.goto(f"http://localhost:{PORT}/")
    expect(page.get_by_role("status")).to_contain_text(f"Check CORS for http://localhost:{PORT}")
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
                check_origin(chrome, f"http://{host}:{PORT}")
            check_diagnostics(chrome)
            # A different origin must have no read permission on the demo API.
            response = pl.request.new_context().get(
                EDGE + "/api/v1/devices", headers={"Origin": "http://localhost:18082"}
            )
            assert response.ok and "access-control-allow-origin" not in response.headers
        finally:
            chrome.close()
