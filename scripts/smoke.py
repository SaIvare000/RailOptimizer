#!/usr/bin/env python3
"""Check the built offline UI and Axum API against a running RailOpt instance."""
import json
import os
from pathlib import Path
import tempfile
import urllib.error
import urllib.request

from playwright.sync_api import expect, sync_playwright

BASE = os.environ.get("RAILOPT_URL", "http://127.0.0.1:8080")


def http(path, payload=None, method=None, expected=200):
    body = json.dumps(payload).encode() if payload is not None else None
    request = urllib.request.Request(
        BASE + path, data=body, method=method,
        headers={"Content-Type": "application/json"},
    )
    try:
        response = urllib.request.urlopen(request, timeout=10)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        assert response.status == expected, (path, response.status)
        return json.load(response)


def api_smoke():
    health = http("/health")
    assert health["simulated"] and not health["provider"]["live"]
    assert health["provider"]["requests_sent"] == 0
    query = health["demo_query"]
    places = http("/v1/stations?q=%E5%B9%BF%E5%B7%9E%E5%8D%97")
    namesakes = [place["id"] for place in places if place["name"] == "广州南"]
    assert namesakes == ["GZS", "GZN"]
    first = http("/v1/search", query)
    assert first["result"]["itineraries"] and first["result"]["pending"]
    assert first["result"]["termination"] == "source_unavailable"
    assert first["result"]["stats"]["provider_requests"] == 0
    assert first["result"]["coverage"]["simulated"]
    assert not first["result"]["coverage"]["pareto_certified"]
    assert all(row["total_price_fen"] is not None for row in first["result"]["itineraries"])
    ordered = http("/v1/rerank", {"job_id": first["job_id"], "weights": [0, 1] + [0] * 8})
    assert ordered["scope"] == "cached_verified_only"
    prices = [row["total_price_fen"] for row in ordered["itineraries"]]
    assert prices == sorted(prices)
    assert http("/v1/search", {**query, "people": 0}, expected=400)["code"] == "invalid_input"
    assert http("/v1/search", {**query, "to": query["from"]}, expected=400)["code"] == "invalid_input"
    assert http("/v1/rerank", {"job_id": first["job_id"], "weights": [-1] + [0] * 9}, expected=400)["code"] == "invalid_input"
    job = http("/v1/jobs", query, expected=202)["job_id"]
    request = urllib.request.Request(BASE + f"/v1/jobs/{job}/events")
    with urllib.request.urlopen(request, timeout=10) as stream:
        for line in stream:
            if line.startswith(b"data: "):
                update = json.loads(line[6:])
                assert update["stage"] != "error"
                if update["stage"] == "done":
                    break
        else:
            raise AssertionError("missing SSE terminal message")
    assert http(f"/v1/jobs/{job}")["job_id"] == job
    assert http(f"/v1/jobs/{job}", method="DELETE")["cancellation_requested"]


def ui_smoke():
    with sync_playwright() as playwright:
        executable = os.environ.get("CHROMIUM_EXECUTABLE")
        options = {"executable_path": executable} if executable else {}
        browser = playwright.chromium.launch(headless=True, **options)
        desktop = browser.new_page(viewport={"width": 1440, "height": 1000})
        exceptions = []
        desktop.on("pageerror", lambda error: exceptions.append(str(error)))
        desktop.goto(BASE, wait_until="networkidle")
        expect(desktop.get_by_role("heading", name="铁路行程规划")).to_be_visible()
        expect(desktop.get_by_text("离线模拟")).to_be_visible()
        expect(desktop.locator(".journey.featured")).to_be_visible()
        assert desktop.locator(".journey").count() >= 3
        desktop.get_by_role("button", name="最低价", exact=True).click()
        expect(desktop.locator(".journey.featured")).to_contain_text("D811")
        desktop.locator(".journey.featured").get_by_role("button", name="分段明细").click()
        expect(desktop.locator(".journey.featured .leg-list")).to_be_visible()
        expect(desktop.locator(".journey.featured .leg-list")).to_contain_text("换乘余量")
        desktop.get_by_role("button", name="最快", exact=True).click()
        expect(desktop.locator(".journey.featured")).to_contain_text("G901")
        desktop.get_by_role("button", name="舒适", exact=True).click()
        expect(desktop.locator(".journey.featured")).to_contain_text("G121")
        desktop.get_by_text("调整权重", exact=True).click()
        slider = desktop.get_by_role("slider").first
        slider.focus()
        slider.press("End")
        expect(desktop.get_by_role("button", name="综合", exact=True)).to_have_attribute("aria-pressed", "true")
        desktop.get_by_text("调整权重", exact=True).click()
        desktop.get_by_role("button", name="查看待核实方案", exact=False).click()
        expect(desktop.get_by_text("报价过期", exact=True).first).to_be_visible()
        departure = desktop.get_by_role("combobox", name="出发地", exact=True)
        departure.fill("广州南")
        desktop.get_by_role("option", name="广州南 GZS 广州").click()
        expect(desktop.get_by_text("条件已修改", exact=False)).to_be_visible()
        desktop.get_by_role("button", name="搜索行程").click()
        expect(desktop.get_by_text("广州南 → 武汉", exact=True)).to_be_visible()
        assert not exceptions, exceptions

        mobile = browser.new_page(viewport={"width": 390, "height": 844}, is_mobile=True, device_scale_factor=1, has_touch=True)
        mobile.goto(BASE, wait_until="networkidle")
        expect(mobile.locator(".journey.featured")).to_be_visible()
        assert mobile.evaluate("document.documentElement.scrollWidth <= innerWidth")
        mobile.get_by_role("button", name="更多约束与偏好").click()
        mobile.get_by_text("允许同城跨站", exact=True).click()
        expect(mobile.get_by_role("checkbox", name="允许同城跨站")).to_be_checked()
        assert mobile.evaluate("document.documentElement.scrollWidth <= innerWidth")
        if os.environ.get("RAILOPT_SCREENSHOTS"):
            output = Path(os.environ.get("RAILOPT_SCREENSHOTS", tempfile.gettempdir()))
            output.mkdir(exist_ok=True, parents=True)
            desktop.screenshot(path=output / "railopt-desktop.png", full_page=True)
            mobile.screenshot(path=output / "railopt-mobile.png", full_page=True)
        browser.close()


if __name__ == "__main__":
    api_smoke()
    ui_smoke()
    print("Axum API, SSE, cancellation endpoint and Chromium desktop/mobile passed")
