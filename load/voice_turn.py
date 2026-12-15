"""Local TURN smoke test. Creates two users and one guild in the local API."""

import argparse
import asyncio
import json
import math
from array import array
from urllib.request import Request, urlopen
from uuid import uuid4

from livekit import rtc


def post(path, token=None, **payload):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = Request("http://127.0.0.1:8080" + path, json.dumps(payload).encode(), headers)
    with urlopen(request, timeout=10) as response:
        return json.load(response)


def register():
    name = "turn" + uuid4().hex[:10]
    return post(
        "/auth/register", username=name, email=f"{name}@example.com", password=uuid4().hex
    )["access_token"]


def tickets():
    sender, receiver = register(), register()
    guild = post("/guilds", sender, name="TURN test")
    post("/guilds/join", receiver, invite_code=guild["invite_code"])
    channel = post(f"/guilds/{guild['id']}/channels", sender, name="call", kind="voice")
    return [post(f"/channels/{channel['id']}/voice", user) for user in (sender, receiver)]


async def connect(room, ticket, transport):
    turn = ticket["turn"]
    urls = [url for url in turn["urls"] if url.endswith(f"?transport={transport}")]
    if not urls or not turn["relay_only"]:
        raise RuntimeError("Start the local stack with compose.turn.yml")
    server = rtc.IceServer(urls=urls, username=turn["username"], password=turn["credential"])
    config = rtc.RtcConfiguration(
        ice_transport_type=rtc.IceTransportType.TRANSPORT_RELAY, ice_servers=[server]
    )
    await room.connect(ticket["url"], ticket["token"], rtc.RoomOptions(rtc_config=config))


async def transmit(source):
    # 10 ms of a 500 Hz tone at 48 kHz.
    samples = array("h", (int(5000 * math.sin(i * math.pi / 48)) for i in range(480)))
    frame = rtc.AudioFrame(samples.tobytes(), 48000, 1, 480)
    while True:
        await source.capture_frame(frame)


async def call(pair, transport):
    sender, receiver = rtc.Room(), rtc.Room()
    subscribed = asyncio.get_running_loop().create_future()

    @receiver.on("track_subscribed")
    def on_track(track, *_):
        if not subscribed.done():
            subscribed.set_result(track)

    source = rtc.AudioSource(48000, 1)
    try:
        await connect(sender, pair[0], transport)
        await connect(receiver, pair[1], transport)
        mic = rtc.LocalAudioTrack.create_audio_track("test", source)
        await sender.local_participant.publish_track(
            mic, rtc.TrackPublishOptions(source=rtc.TrackSource.SOURCE_MICROPHONE)
        )
        sending = asyncio.create_task(transmit(source))
        try:
            stream = rtc.AudioStream(await subscribed)
            try:
                async for event in stream:
                    if max(event.frame.data) > 100:
                        print(f"TURN/{transport}: audio received")
                        return
                raise RuntimeError("No audible frames")
            finally:
                await stream.aclose()
        finally:
            sending.cancel()
            await asyncio.gather(sending, return_exceptions=True)
    finally:
        await source.aclose()
        await asyncio.gather(sender.disconnect(), receiver.disconnect())


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("transport", choices=["udp", "tcp"])
    args = parser.parse_args()
    asyncio.run(asyncio.wait_for(call(tickets(), args.transport), timeout=30))
