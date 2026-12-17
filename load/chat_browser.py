"""Run against the test API and Vite started by test_sfu.sh."""
import shutil
import time

from playwright.sync_api import expect, sync_playwright

from voice_api import post
from voice_browser import account


def main():
    name, password, token = account()
    guild = post("/guilds", token, name="Slow responses")
    _, _, other = account()
    post("/guilds/join", other, invite_code=guild["invite_code"])
    path = f"/guilds/{guild['id']}/channels"
    slow = post(path, token, name="slowchannel", kind="text")
    fast = post(path, token, name="fastchannel", kind="text")
    history = f"/channels/{slow['id']}/messages"
    post(history, token, content="old snapshot")
    post(f"/channels/{fast['id']}/messages", token, content="fast snapshot")
    with sync_playwright() as driver:
        browser = driver.chromium.launch(
            executable_path=shutil.which("chromium") or shutil.which("google-chrome")
        )
        try:
            context = browser.new_context()
            page = context.new_page()
            page.set_default_timeout(10000)
            page.goto("http://127.0.0.1:5173")
            page.locator("[name=login]").fill(name)
            page.locator("[name=password]").fill(password)
            page.locator("button[type=submit]").click()
            fast_button = page.get_by_role("button", name="fastchannel")
            slow_button = page.get_by_role("button", name="slowchannel")
            draft = page.get_by_label("сообщение", exact=True)
            fast_button.click()
            expect(page.get_by_text("fast snapshot")).to_be_visible()
            draft.fill("private draft")

            held = []

            def delay(route):
                held.append((route, route.fetch()))

            def snapshot():
                deadline = time.monotonic() + 5
                while not held and time.monotonic() < deadline:
                    page.wait_for_timeout(25)
                assert held, "history request did not arrive"
                return held.pop()

            page.route(f"**{history}?*", delay)
            slow_button.click()
            expect(page.get_by_role("status")).to_be_visible()
            expect(draft).to_have_value("")
            fast_button.click()
            expect(page.get_by_text("fast snapshot")).to_be_visible()
            route, response = snapshot()
            route.fulfill(response=response)
            expect(draft).to_have_value("private draft")
            expect(page.get_by_text("old snapshot")).to_have_count(0)

            slow_button.click()
            expect(page.get_by_role("status")).to_be_visible()
            route, response = snapshot()
            post(history, token, content="new during load")
            live = page.get_by_text("new during load")
            expect(live).to_be_visible()
            route.fulfill(response=response)
            expect(page.get_by_text("old snapshot")).to_be_visible()
            expect(live).to_have_count(1)

            page.unroute(f"**{history}?*")
            fast_button.click()
            expect(page.get_by_text("fast snapshot")).to_be_visible()
            post(history, other, content="unread until confirmed")
            badge = slow_button.locator(".unread")
            expect(badge).to_be_visible()
            read_url = f"**/channels/{slow['id']}/read"
            page.route(read_url, lambda r: r.fulfill(
                status=503, json={"error": {"code": "unavailable", "message": "read failed"}}
            ))
            slow_button.click()
            expect(page.get_by_text("read failed", exact=False)).to_be_visible()
            expect(badge).to_be_visible()
            page.unroute(read_url)
            slow_button.click()
            expect(badge).to_have_count(0)

            second = context.new_page()
            second.goto(page.url)
            second.get_by_role("button", name="выйти", exact=True).click()
            expect(page.locator("[name=login]")).to_be_visible()
            expect(page.locator(".composer")).to_have_count(0)
            print("Chromium: delayed history, isolated drafts, WebSocket and cross-tab logout passed")
        finally:
            browser.close()


if __name__ == "__main__":
    main()
