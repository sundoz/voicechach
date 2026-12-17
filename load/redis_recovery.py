"""Test the local API with a disposable Redis container and a test database."""
import asyncio
import json
import os
import socket
import subprocess
import time
from urllib.request import urlopen

from websockets.asyncio.client import connect

from voice_api import post, register, request


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True, timeout=60).strip()


async def exercise(container):
    token = register()
    guild = post("/guilds", token, name="Redis recovery")
    channel = request("GET", f"/guilds/{guild['id']}/channels", token)[0]["id"]
    async with connect("ws://127.0.0.1:8080/ws", proxy=None) as ws:
        await ws.send(json.dumps({"op": "identify", "token": token}))
        ready = json.loads(await ws.recv())
        assert ready["op"] == "ready"
        await ws.send(json.dumps({"op": "subscribe", "channel_id": channel}))
        assert json.loads(await ws.recv())["op"] == "subscribed"
        for action in [
            ("exec", container, "redis-cli", "CLIENT", "KILL", "TYPE", "pubsub"),
            ("restart", container),
        ]:
            await asyncio.to_thread(docker, *action)
            snapshot = json.loads(await asyncio.wait_for(ws.recv(), 15))
            assert snapshot["op"] == "resync" and snapshot["presences"] == ready["presences"]
            sent = post(f"/channels/{channel}/messages", token, content="recovered")
            event = json.loads(await asyncio.wait_for(ws.recv(), 5))
            assert event["event"] == "MESSAGE_CREATE" and event["data"]["id"] == sent["id"]
            print(f"{action[0]}: presence restored, message received on original WebSocket")


def main():
    database = os.environ["DATABASE_URL"]
    # Docker may reassign dynamically published ports across a restart.
    with socket.socket() as probe, socket.socket() as api:
        api.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        api.bind(("127.0.0.1", 8080))
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    container = docker("run", "-d", "-p", f"127.0.0.1:{port}:6379", "redis:7-alpine",
                       "redis-server", "--save", "", "--appendonly", "no")
    try:
        env = dict(os.environ, APP__DATABASE__URL=database, APP__SERVER__HOST="127.0.0.1",
                   APP__SERVER__PORT="8080", APP__REDIS__URL=f"redis://127.0.0.1:{port}")
        with subprocess.Popen(["target/debug/server"], env=env) as server:
            try:
                for _ in range(50):
                    time.sleep(0.2)
                    if server.poll() is not None:
                        raise RuntimeError("Test API stopped")
                    try:
                        with urlopen("http://127.0.0.1:8080/health/ready", timeout=1):
                            break
                    except OSError:
                        continue
                else:
                    raise RuntimeError("Test API not ready")
                asyncio.run(exercise(container))
            finally:
                server.terminate()
    finally:
        docker("rm", "-fv", container)


if __name__ == "__main__":
    main()
