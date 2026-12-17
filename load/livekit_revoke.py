"""Local LiveKit smoke test with two accounts and a private test guild."""
import asyncio
from urllib.error import HTTPError

from livekit import rtc

from voice_api import post, register, request


async def main():
    owner, member = register(), register()
    guild = post("/guilds", owner, name="LiveKit revocation")
    post("/guilds/join", member, invite_code=guild["invite_code"])
    root = f"/guilds/{guild['id']}"
    channel = post(f"{root}/channels", owner, name="call", kind="voice")
    endpoint = f"/channels/{channel['id']}/voice"
    other = post(f"{root}/channels", owner, name="other", kind="voice")
    second_endpoint = f"/channels/{other['id']}/voice"
    roles = request("GET", f"{root}/roles", owner)
    everyone = next(r for r in roles if r["name"] == "@everyone")
    role = f"{root}/roles/{everyone['id']}"
    for permissions in (1, 0):  # listen only, then no access
        ticket = post(endpoint, member)
        other_ticket = post(second_endpoint, member)
        assert ticket["can_speak"] == bool(permissions)
        peer = rtc.Room()
        ended = asyncio.Event()
        peer.on("disconnected", lambda reason: ended.set())
        await peer.connect(ticket["url"], ticket["token"])
        try:
            await asyncio.to_thread(request, "PATCH", role, owner, permissions=permissions)
            await asyncio.wait_for(ended.wait(), 8)
        finally:
            await peer.disconnect()

        fresh = post(endpoint, owner)
        current = rtc.Room()
        await current.connect(fresh["url"], fresh["token"])
        try:
            for old in (ticket, other_ticket):
                stale = rtc.Room()
                try:
                    await stale.connect(old["url"], old["token"])
                except rtc.ConnectError as error:
                    assert "404" in str(error), error
                    assert current.isconnected()
                else:
                    raise AssertionError("LiveKit accepted a revoked ticket")
                finally:
                    await stale.disconnect()
        finally:
            await current.disconnect()
    try:
        post(endpoint, member)
    except HTTPError as error:
        assert error.code == 403
    else:
        raise AssertionError("API issued a ticket after VIEW_CHANNEL revocation")
    print("LiveKit disconnected both calls and rejected all stale tickets")


if __name__ == "__main__":
    asyncio.run(asyncio.wait_for(main(), 60))
