"""Send a synthetic tone through /ws and the local str0m SFU."""
import asyncio
import json
import math
from array import array
from contextlib import AsyncExitStack
from uuid import uuid4

from aiortc import AudioStreamTrack, RTCConfiguration, RTCPeerConnection, RTCSessionDescription
from websockets.asyncio.client import connect

from voice_api import post, register


class Tone(AudioStreamTrack):
    async def recv(self):
        frame = await super().recv()
        samples = array("h", (int(6000 * math.sin(i * math.pi / 8)) for i in range(frame.samples)))
        frame.planes[0].update(samples.tobytes())
        return frame


async def signal(ws, request):
    await ws.send(json.dumps(request))
    while True:
        response = json.loads(await ws.recv())
        if response["op"] != "dispatch":
            return response


async def join(stack, token, channel, sender=False):
    ws = await stack.enter_async_context(connect("ws://127.0.0.1:8080/ws", proxy=None))
    ready = await signal(ws, {"op": "identify", "token": token})
    assert ready["op"] == "ready"
    pc = RTCPeerConnection(RTCConfiguration(iceServers=[]))
    stack.push_async_callback(pc.close)
    pc.addTransceiver(Tone() if sender else "audio", direction="sendonly")
    for _ in range(3):
        pc.addTransceiver("audio", direction="recvonly")
    await pc.setLocalDescription(await pc.createOffer())
    call = str(uuid4())
    answer = await signal(ws, {
        "op": "voice_offer", "channel_id": channel, "id": call, "sdp": pc.localDescription.sdp
    })
    assert answer["op"] == "voice_answer" and answer["id"] == call, answer.get("code")
    await pc.setRemoteDescription(RTCSessionDescription(answer["sdp"], "answer"))
    assert answer["can_speak"]
    return pc, ws, call


async def hear(receiver, index):
    track = receiver.getTransceivers()[index].receiver.track
    while True:
        frame = await track.recv()
        if max(array("h", bytes(frame.planes[0]))) > 100:
            return


async def main():
    a, b, c = register(), register(), register()
    guild = post("/guilds", a, name="SFU test")
    for token in (b, c):
        post("/guilds/join", token, invite_code=guild["invite_code"])
    channel = post(f"/guilds/{guild['id']}/channels", a, name="call", kind="voice")["id"]
    async with AsyncExitStack() as stack:
        _, ws, call = await join(stack, a, channel, True)
        second, _, _ = await join(stack, b, channel, True)
        receiver, _, _ = await join(stack, c, channel)
        await asyncio.gather(hear(second, 1), hear(receiver, 1), hear(receiver, 2))
        print("SFU: two sources received on separate tracks")
        await ws.send(json.dumps({"op": "voice_leave", "id": call}))
        assert (await signal(ws, {"op": "heartbeat"}))["op"] == "heartbeat_ack"


if __name__ == "__main__":
    asyncio.run(asyncio.wait_for(main(), 25))
