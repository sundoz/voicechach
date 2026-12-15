"""Exercise two separate Chromium sessions with synthetic microphones."""
import shutil
from uuid import uuid4

from playwright.sync_api import expect, sync_playwright

from voice_api import post


def account():
    name = "mic" + uuid4().hex[:10]
    password = uuid4().hex
    data = post("/auth/register", username=name, email=f"{name}@example.com", password=password)
    return name, password, data["access_token"]


def enter(browser, username, password):
    page = browser.new_page()
    page.set_default_timeout(15000)
    page.goto("http://127.0.0.1:5173")
    page.locator("[name=login]").fill(username)
    page.locator("[name=password]").fill(password)
    page.locator("button[type=submit]").click()
    page.get_by_role("button", name="studio").click()
    page.get_by_role("button", name="Войти в голосовой канал").click()
    expect(page.get_by_role("button", name="Включить микрофон")).to_be_visible(timeout=20000)
    return page


def main():
    alice, bob = account(), account()
    guild = post("/guilds", alice[2], name="Browser test")
    post("/guilds/join", bob[2], invite_code=guild["invite_code"])
    post(f"/guilds/{guild['id']}/channels", alice[2], name="studio", kind="voice")
    with sync_playwright() as driver:
        browser = driver.chromium.launch(
            executable_path=shutil.which("chromium") or shutil.which("google-chrome"),
            args=["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"],
        )
        try:
            sender = enter(browser, *alice[:2])
            listener = enter(browser, *bob[:2])
            expect(listener.get_by_text("В канале · 2 из 4")).to_be_visible()
            sender.get_by_role("button", name="Включить микрофон").click()
            speaking = listener.get_by_text(f"{alice[0]} · говорит")
            expect(speaking).to_be_visible(timeout=10000)
            listener.get_by_role("button", name="Выключить звук").click()
            expect(listener.locator(".voice audio")).to_have_count(3)
            for audio in listener.locator(".voice audio").all():
                expect(audio).to_have_js_property("muted", True)
            sender.get_by_role("button", name="Выключить микрофон").click()
            expect(speaking).not_to_be_visible()
            sender.get_by_role("button", name="Выйти из звонка").click()
            expect(listener.get_by_text("В канале · 1 из 4")).to_be_visible()
            print("Chromium: join, roster, speech, mute and leave passed")
        finally:
            browser.close()


if __name__ == "__main__":
    main()
