"""Language checks for Chrome and an isolated Tauri WebView2 test profile."""
import argparse
import datetime as dt
import json
from pathlib import Path
import re

from playwright.sync_api import expect, sync_playwright
from windows_interaction import Edge, T0, item, open_page

LOCALES = Path(__file__).resolve().parents[1] / "src" / "locales"
NOTE = "Rain 2.5 {} · Привет · Grüße · ¡Hola!"


def check(page, url, expected, restore=False):
    edge = Edge()
    edge.items.append(item("test", "weather", "storm", "user", "user_reported",
                           T0 - 120000, note=NOTE))
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.route(re.compile(r".*/(api/v1/(devices|event-types|storage|hub)|health/live).*"), edge.handle)
    open_page(page, url)
    language = page.locator("#language")
    expect(language).to_have_value(expected)
    if restore:
        expect(page.locator("html")).to_have_attribute("lang", "es")
        print("ok restored Spanish after restart")
        return
    page.select_option("#zone", "utc")
    for code in ["de", "en", "ru", "es"]:
        strings = json.loads((LOCALES / f"{code}.json").read_text(encoding="utf-8"))
        language.select_option(code)
        expect(page.locator("html")).to_have_attribute("lang", code)
        expect(page.locator("h1")).to_have_text(strings["title"])
        expect(page).to_have_title("Rhizo Edge | " + strings["title"])
        expect(page.locator("#zone")).to_have_value("utc")
        expect(page.locator("#refresh")).to_have_attribute("title", strings["refresh_tip"])
        expect(page.locator(".presets button").first).to_have_attribute("title", strings["range_15m"])
        expect(page.locator(".card h2").first).to_have_text(strings["moisture"])
        expect(page.locator(".value").first).to_contain_text(strings["decimal"])
        for unit in ["%", "°C", "µS/cm"]:
            expect(page.locator(".cards")).to_contain_text(unit)
        expect(page.locator("path.line[d^=M]")).to_have_count(3)
        chart = page.locator(".chart").first
        expect(chart.locator(".plot")).to_have_attribute(
            "aria-label", strings["chart_help"].format(strings["moisture"], "%"))
        expect(chart).to_contain_text(strings["faults"])
        expect(chart).to_contain_text(strings["avg"])
        stamp = dt.datetime.fromtimestamp((T0 - 120000) / 1000, dt.UTC)
        month = strings["months"].split()[stamp.month - 1]
        date = strings["date"].replace("%-d", str(stamp.day)).replace("%b", month)
        expect(page.locator("#events li").filter(has_text=NOTE)).to_contain_text(
            f"{date}, {stamp:%H:%M:%S} UTC")
        expect(page.locator("#events")).to_contain_text(strings["storm"])
        expect(page.locator("#events")).to_contain_text(NOTE)
        page.locator(".add").click()
        dialog = page.locator("dialog")
        expect(dialog.locator("option[value=storm]")).to_have_text(strings["storm"])
        dialog.locator("select[name=type]").select_option("storm")
        expect(dialog).to_contain_text(strings["hail"])
        dialog.locator("input[name='details.wind_kmh']").fill("abc")
        dialog.locator("button[type=submit]").click()
        expect(dialog.locator("[role=alert]")).to_have_text(strings["numeric"].format(strings["wind"]))
        dialog.get_by_role("button", name=strings["cancel"], exact=True).click()
        assert page.evaluate("localStorage.getItem('rhizo-ui-language')") == code
        page.locator("#storage summary").click()
        expect(page.locator("#storage")).to_contain_text(strings["raw_samples"])
        expect(page.locator("#storage")).to_contain_text("25" + strings["group"] + "920")
        print("ok", code)
    open_page(page, url)
    expect(language).to_have_value("es")
    assert not edge.writes and not edge.unsafe and not errors, errors
    page.unroute_all(behavior="ignoreErrors")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--url", default="http://127.0.0.1:18081/")
    parser.add_argument("--cdp", help="WebView2 debugging address, use a fresh profile")
    parser.add_argument("--restore", action="store_true")
    args = parser.parse_args()
    with sync_playwright() as pl:
        if args.cdp:
            page = pl.chromium.connect_over_cdp(args.cdp).contexts[0].pages[0]
            code = page.evaluate("navigator.language").split("-")[0]
            detected = code if (LOCALES / f"{code}.json").exists() else "en"
            check(page, page.url, "es" if args.restore else detected, args.restore)
        else:
            chrome = pl.chromium.launch(channel="chrome")
            for locale, expected in [("fr-FR", "en"), ("es-MX", "es"), ("de-AT", "de")]:
                page = chrome.new_page(locale=locale)
                page.goto(args.url)
                expect(page.locator("#language")).to_have_value(expected)
                page.close()
            check(chrome.new_page(locale="ru-RU"), args.url, "ru")
            chrome.close()
