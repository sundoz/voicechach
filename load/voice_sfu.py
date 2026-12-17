"""Send a synthetic tone through /ws and the local str0m SFU."""
import argparse
import asyncio
import json
import math
import socket
from array import array
from contextlib import AsyncExitStack
from uuid import uuid4

from aioice import stun
from aiortc import (
    AudioStreamTrack, RTCBundlePolicy, RTCConfiguration, RTCIceServer,
    RTCIceTransportPolicy, RTCPeerConnection, RTCSessionDescription,
)
from websockets.asyncio.client import connect

from voice_api import post, register, request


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
        if response["op"] not in ("dispatch", "voice_members"):
            return response


async def roster(ws, call, count, speaking):
    async with asyncio.timeout(6):
        while True:
            frame = json.loads(await ws.recv())
            if frame["op"] != "voice_members" or frame["id"] != call:
                continue
            members = frame["members"]
            assert len({m["user_id"] for m in members}) == len(members)
            assert all(m["username"] for m in members)
            if len(members) == count and sum(m["speaking"] for m in members) == speaking:
                return members


def ice_config(token, channel, transport):
    turn = post(f"/channels/{channel}/voice/ice", token).get("turn")
    config = RTCConfiguration(iceServers=[], bundlePolicy=RTCBundlePolicy.MAX_BUNDLE)
    if transport:
        assert turn and turn["relay_only"]
        url = next(url for url in turn["urls"] if url.endswith(f"?transport={transport}"))
        config.iceServers = [RTCIceServer(url, turn["username"], turn["credential"])]
        config.iceTransportPolicy = RTCIceTransportPolicy.RELAY
    else:
        assert not turn, "Use --turn udp or --turn tcp for the relay setup"
    return config


async def join(stack, token, channel, transport, sender=False):
    ws = await stack.enter_async_context(connect("ws://127.0.0.1:8080/ws", proxy=None))
    ready = await signal(ws, {"op": "identify", "token": token})
    assert ready["op"] == "ready"
    pc = RTCPeerConnection(ice_config(token, channel, transport))
    stack.push_async_callback(pc.close)
    pc.addTransceiver(Tone() if sender else "audio", direction="sendonly")
    for _ in range(3):
        pc.addTransceiver("audio", direction="recvonly")
    await pc.setLocalDescription(await pc.createOffer())
    if transport:
        candidates = [line for line in pc.localDescription.sdp.splitlines() if line.startswith("a=candidate:")]
        assert candidates and all(" typ relay " in line for line in candidates)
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


def check_nat():
    """Confirm source translation at the Docker boundary, using only local coturn."""
    request = stun.Message(stun.Method.BINDING, stun.Class.REQUEST)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.settimeout(3)
        sock.connect(("127.0.0.1", 3478))
        sock.send(bytes(request))
        reply = stun.parse_message(sock.recv(2048))
        assert reply.transaction_id == request.transaction_id
        mapped = reply.attributes["XOR-MAPPED-ADDRESS"]
        assert mapped != sock.getsockname(), "Expected a translated client endpoint"
        print("STUN confirmed NAT", sock.getsockname(), "->", mapped)


async def main(transport):
    a, b, c = register(), register(), register()
    guild = post("/guilds", a, name="SFU test")
    for token in (b, c):
        post("/guilds/join", token, invite_code=guild["invite_code"])
    channel = post(f"/guilds/{guild['id']}/channels", a, name="call", kind="voice")["id"]
    async with AsyncExitStack() as stack:
        first, ws, call = await join(stack, c, channel, transport, True)
        second, speaker, speaker_id = await join(stack, b, channel, transport, True)
        receiver, observer, observer_id = await join(stack, a, channel, transport)
        await asyncio.gather(hear(second, 1), hear(receiver, 1), hear(receiver, 2))
        print("SFU: two sources received on separate tracks")
        active = await roster(observer, observer_id, 3, 2)
        first.getSenders()[0].replaceTrack(None)
        quiet = await roster(observer, observer_id, 3, 1)
        assert active[0]["speaking"] and not quiet[0]["speaking"]
        await ws.send(json.dumps({"op": "voice_leave", "id": call}))
        assert (await signal(ws, {"op": "heartbeat"}))["op"] == "heartbeat_ack"
        remaining = await roster(observer, observer_id, 2, 1)
        assert active[0]["user_id"] not in {m["user_id"] for m in remaining}
        print(f"Roster, speech, silence, leave and heartbeat passed ({transport or 'direct'})")

        # The remaining sender keeps transmitting. Only the owner keeps access.
        roles = f"/guilds/{guild['id']}/roles"
        everyone = next(r for r in request("GET", roles, a) if r["name"] == "@everyone")
        request("PATCH", f"{roles}/{everyone['id']}", a, permissions=1)  # VIEW_CHANNEL
        alone = await roster(observer, observer_id, 1, 0)
        assert alone[0]["user_id"] == active[2]["user_id"]
        async with asyncio.timeout(5):
            while True:
                event = json.loads(await speaker.recv())
                if event["op"] == "voice_ended":
                    assert event["id"] == speaker_id
                    break
        print("Revocation removed the active sender from the SFU")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--turn", choices=["udp", "tcp"])
    parser.add_argument("--check-nat", action="store_true")
    args = parser.parse_args()
    if args.check_nat:
        check_nat()
    asyncio.run(asyncio.wait_for(main(args.turn), 45))
