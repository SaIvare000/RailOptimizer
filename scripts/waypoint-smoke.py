"""Run against a started portable build. The browser test does not contact 12306."""
import os
import re
from playwright.sync_api import expect, sync_playwright

base = os.environ["RAILOPT_URL"]

with sync_playwright() as p:
    browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_EXECUTABLE"))
    page = browser.new_page(viewport={"width": 390, "height": 800})
    errors = []
    page.on("pageerror", lambda error: errors.append(error.message))
    page.goto(base, wait_until="networkidle")
    expect(page.get_by_role("heading", name="铁路行程优化")).to_be_visible()
    page.get_by_role("button", name="用示例体验").click()
    expect(page.get_by_role("heading", name=re.compile("广州 → 衡阳东 → 长沙南 → 武汉"))).to_be_visible()
    expect(page.locator("#trips article").first).to_be_visible()
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.get_by_role("button", name="添加必经站").click()
    page.get_by_role("button", name="添加必经站").click()
    page.get_by_label("必经站 1", exact=True).fill("南京南")
    page.get_by_label("必经站 2", exact=True).fill("杭州东")
    page.get_by_role("button", name="交换车站").click()
    expect(page.get_by_label("必经站 1", exact=True)).to_have_value("杭州东")
    expect(page.get_by_label("必经站 2", exact=True)).to_have_value("南京南")
    with page.expect_request("**/v1/optimize") as request:
        page.route("**/v1/optimize", lambda route: route.fulfill(
            status=400, json={"message":"请求已截获"}
        ))
        page.get_by_role("button", name="优化行程").click()
    assert request.value.post_data_json["via"] == ["HGH","NKH"]
    assert request.value.post_data_json["from"] == "AOH"
    expect(page.get_by_role("status")).to_have_text("请求已截获")
    page.get_by_role("button", name="移除必经站 1").click()
    expect(page.get_by_label("必经站 1", exact=True)).to_have_value("南京南")
    assert not errors, errors
