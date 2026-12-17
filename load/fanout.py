"""Measure end-to-end fanout to independent sockets of one member on localhost."""
import argparse
import asyncio
import json
import math
import time
from contextlib import AsyncExitStack

from websockets.asyncio.client import connect

from voice_api import post, register, request


async def message(peer):
    while True:
        frame = await peer.recv()
        if json.loads(frame).get("event") != "PRESENCE_UPDATE":
            return frame


async def main(sockets, messages, distinct):
    writer, reader = register(), register()
    guild = post("/guilds", writer, name="fanout")
    post("/guilds/join", reader, invite_code=guild["invite_code"])
    channel = request("GET", f"/guilds/{guild['id']}/channels", writer)[0]["id"]
    async with AsyncExitStack() as stack:
        peers = []
        for index in range(sockets):
            if distinct and index:
                reader = await asyncio.to_thread(register)
                await asyncio.to_thread(post, "/guilds/join", reader, invite_code=guild["invite_code"])
            ws = await stack.enter_async_context(connect("ws://127.0.0.1:8080/ws", proxy=None))
            await ws.send(json.dumps({"op": "identify", "token": reader}))
            assert json.loads(await ws.recv())["op"] == "ready"
            await ws.send(json.dumps({"op": "subscribe", "channel_id": channel}))
            assert json.loads(await ws.recv())["op"] == "subscribed"
            peers.append(ws)
        samples = []
        for i in range(messages + 3):
            start = time.perf_counter()
            sent = await asyncio.to_thread(post, f"/channels/{channel}/messages", writer, content=str(i))
            frames = await asyncio.wait_for(asyncio.gather(*((message(p) if distinct else p.recv()) for p in peers)), 8)
            elapsed = (time.perf_counter() - start) * 1000
            for frame in frames:
                event = json.loads(frame)
                assert event["event"] == "MESSAGE_CREATE" and event["data"]["id"] == sent["id"]
            if i >= 3:
                samples.append(elapsed)
        samples.sort()
        print(f"{sockets} sockets, {messages} messages, p95 {samples[math.ceil(.95*messages)-1]:.1f} ms")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--sockets", type=int, default=32)
    parser.add_argument("--messages", type=int, default=40)
    parser.add_argument("--distinct", action="store_true")
    args = parser.parse_args()
    asyncio.run(main(args.sockets, args.messages, args.distinct))
