"""Start a private SFU and local test API. Exercise SIGTERM during two calls."""
import asyncio
import json
import os
import subprocess
import tempfile
from contextlib import AsyncExitStack
from pathlib import Path
from urllib.request import urlopen

from voice_api import post, register
from voice_sfu import hear, join


async def ended(ws, call):
    while True:
        frame = json.loads(await ws.recv())
        if frame["op"] == "voice_ended" and frame["id"] == call:
            return


async def exercise(env):
    path = Path(env["APP__SFU_SOCKET"])
    sender, listener = register(), register()
    guild = post("/guilds", sender, name="Restart")
    post("/guilds/join", listener, invite_code=guild["invite_code"])
    rooms = [post(f"/guilds/{guild['id']}/channels", sender, name=name, kind="voice")["id"]
             for name in ("first", "second")]
    for _ in range(2):
        with subprocess.Popen(["target/debug/voice"], env=env) as sfu:
            try:
                while not path.exists():
                    assert sfu.poll() is None
                    await asyncio.sleep(0.05)
                async with AsyncExitStack() as stack:
                    calls, receivers = [], []
                    for room in rooms:
                        for token in (sender, listener):
                            pc, ws, call = await join(stack, token, room, None, token == sender)
                            calls.append((ws, call))
                            if token == listener:
                                receivers.append(pc)
                    await asyncio.gather(*(hear(pc, 1) for pc in receivers))
                    sfu.terminate()
                    assert sfu.wait(timeout=5) == 0
                    assert not path.exists()
                    await asyncio.wait_for(asyncio.gather(*(ended(*pair) for pair in calls)), 5)
            finally:
                if sfu.poll() is None:
                    sfu.kill()
    print("SFU: two rooms, four peers, clean shutdown and rejoin passed")


async def main():
    with tempfile.TemporaryDirectory() as directory:
        env = dict(os.environ, APP__SFU_SOCKET=f"{directory}/control.sock",
                   APP__DATABASE__URL=os.environ["DATABASE_URL"], APP__SERVER__HOST="127.0.0.1",
                   APP__SERVER__PORT="8080", VOICE_IP="127.0.0.1")
        with subprocess.Popen(["target/debug/server"], env=env) as api:
            try:
                for _ in range(50):
                    await asyncio.sleep(0.2)
                    assert api.poll() is None
                    try:
                        with urlopen("http://127.0.0.1:8080/health/ready", timeout=1):
                            break
                    except OSError:
                        continue
                else:
                    raise RuntimeError("API not ready")
                await asyncio.wait_for(exercise(env), 60)
            finally:
                api.terminate()


if __name__ == "__main__":
    asyncio.run(main())
