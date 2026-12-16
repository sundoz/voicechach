#!/usr/bin/env python3
"""Проверяет локальный стенд; --fresh-restore запускает изолированную проверку восстановления."""

import base64
import json
import os
import ssl
import struct
import subprocess
import sys
import time
import tempfile
import shutil
import socket
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
)


def env_file() -> Path:
    chosen = os.environ.get("ENV_FILE")
    if chosen:
        path = Path(chosen)
        return path if path.is_absolute() else ROOT / path
    local = ROOT / "local.env"
    if local.exists():
        return local
    dot = ROOT / ".env"
    if dot.exists():
        return dot
    sys.exit("no deploy/local.env; run make deploy-env")


def load_env(path: Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for raw in path.read_text().splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        values[key] = value.strip().strip("'\"")
    return values


def compose(env: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["docker", "compose", "--env-file", str(env), "-f", str(ROOT / "compose.yml"), *args],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=check,
    )


def wait_ready(opener: urllib.request.OpenerDirector, base: str) -> None:
    deadline = time.time() + 90
    last = "not started"
    while time.time() < deadline:
        try:
            with opener.open(base + "/health/ready", timeout=3) as response:
                if response.status == 200:
                    return
                last = f"status {response.status}"
        except Exception as error:  # noqa: BLE001 — стенд ещё поднимается
            last = str(error)
        time.sleep(2)
    sys.exit(f"edge is not ready: {last}")


def request(opener: urllib.request.OpenerDirector, url: str, *, method: str = "GET", body: bytes | None = None, headers: dict[str, str] | None = None):
    req = urllib.request.Request(url, data=body, headers=headers or {}, method=method)
    try:
        with opener.open(req, timeout=20) as response:
            payload = response.read()
            return response.status, header_map(response.headers), payload
    except urllib.error.HTTPError as error:
        return error.code, header_map(error.headers), error.read()


def header_map(headers) -> dict[str, str]:
    return {key.lower(): value for key, value in headers.items()}


def api(opener, base: str, method: str, path: str, token: str | None = None, payload: dict | None = None):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    body = None if payload is None else json.dumps(payload).encode()
    status, _, raw = request(opener, base + path, method=method, body=body, headers=headers)
    try:
        parsed = json.loads(raw.decode()) if raw else None
    except json.JSONDecodeError:
        parsed = raw.decode(errors="replace")[:500]
    if status >= 400:
        sys.exit(f"{method} {path} -> {status} {parsed}")
    return parsed


def copy_ca(env: Path) -> ssl.SSLContext:
    # `compose cp` пишет файл от root. Читаем PEM из контейнера сами.
    copied = compose(env, "exec", "-T", "edge", "cat", "/data/caddy/pki/authorities/local/root.crt", check=False)
    if copied.returncode != 0 or "BEGIN CERTIFICATE" not in copied.stdout:
        sys.exit(copied.stderr.strip() or "caddy CA was not read")
    return ssl.create_default_context(cadata=copied.stdout)


def websocket_ready(context: ssl.SSLContext, host: str, port: int, token: str) -> None:
    import socket

    raw = socket.create_connection((host, port), timeout=10)
    tls = context.wrap_socket(raw, server_hostname=host)
    key = base64.b64encode(os.urandom(16)).decode()
    host_header = host if port == 443 else f"{host}:{port}"
    tls.sendall(
        (
            "GET /ws HTTP/1.1\r\n"
            f"Host: {host_header}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        ).encode()
    )
    buf = b""
    while b"\r\n\r\n" not in buf:
        chunk = tls.recv(4096)
        if not chunk:
            sys.exit("websocket handshake closed")
        buf += chunk
    head, buf = buf.split(b"\r\n\r\n", 1)
    if b" 101 " not in head.split(b"\r\n", 1)[0]:
        sys.exit("websocket upgrade failed: " + head.decode(errors="replace")[:300])
    send_text(tls, json.dumps({"op": "identify", "token": token}))
    deadline = time.time() + 10
    while time.time() < deadline:
        opcode, payload, buf = recv_frame(tls, buf)
        if opcode == 0x9:
            send_frame(tls, 0xA, payload)
            continue
        if opcode == 0x1:
            frame = json.loads(payload.decode())
            if frame.get("op") == "ready":
                tls.close()
                return
            if frame.get("op") == "error":
                sys.exit(f"websocket error: {frame.get('code')}")
        elif opcode == 0x8:
            sys.exit("websocket closed before ready")
    sys.exit("websocket ready timed out")


def send_text(tls, text: str) -> None:
    send_frame(tls, 0x1, text.encode())


def send_frame(tls, opcode: int, payload: bytes) -> None:
    mask = os.urandom(4)
    header = bytearray([0x80 | opcode])
    length = len(payload)
    if length < 126:
        header.append(0x80 | length)
    elif length < 65536:
        header.append(0x80 | 126)
        header.extend(struct.pack("!H", length))
    else:
        header.append(0x80 | 127)
        header.extend(struct.pack("!Q", length))
    header.extend(mask)
    masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    tls.sendall(bytes(header) + masked)


def recv_frame(tls, buf: bytes) -> tuple[int, bytes, bytes]:
    while True:
        if len(buf) >= 2:
            length = buf[1] & 0x7F
            start = 2
            if length == 126:
                if len(buf) < 4:
                    buf += read_more(tls)
                    continue
                length = struct.unpack("!H", buf[2:4])[0]
                start = 4
            elif length == 127:
                if len(buf) < 10:
                    buf += read_more(tls)
                    continue
                length = struct.unpack("!Q", buf[2:10])[0]
                start = 10
            if buf[1] & 0x80:
                start += 4
            if len(buf) >= start + length:
                return buf[0] & 0x0F, buf[start : start + length], buf[start + length :]
        buf += read_more(tls)


def read_more(tls) -> bytes:
    chunk = tls.recv(4096)
    if not chunk:
        sys.exit("websocket closed")
    return chunk


def server_metrics(env: Path) -> str:
    metrics = compose(env, "exec", "-T", "server", "curl", "-fsS", "http://127.0.0.1:8080/metrics")
    return metrics.stdout


def assert_private(env: Path, service: str, port: str) -> None:
    result = compose(env, "port", service, port, check=False)
    published = [
        line.strip()
        for line in result.stdout.splitlines()
        if line.strip() and not line.strip().endswith(":0")
    ]
    if published:
        sys.exit(f"{service}:{port} is published on {published[0]}")


def smoke(path: Path, *, fresh_restore: bool = False) -> None:
    values = load_env(path)
    base = values["PUBLIC_URL"].rstrip("/")
    if not base.startswith("https://"):
        sys.exit("PUBLIC_URL must be https")
    host_port = base.removeprefix("https://")
    host, _, port_text = host_port.partition(":")
    port = int(port_text or "443")

    context = copy_ca(path)
    opener = urllib.request.build_opener(urllib.request.HTTPSHandler(context=context))
    wait_ready(opener, base)

    status, _, page = request(opener, base + "/")
    text = page.decode(errors="replace")
    if status != 200 or "/assets/" not in text or "/src/main.tsx" in text:
        sys.exit(f"client page is not the production build ({status})")
    asset = text.split('/assets/', 1)[1].split('"', 1)[0]
    status, headers, _ = request(opener, base + "/assets/" + asset)
    if status != 200 or "javascript" not in headers.get("content-type", ""):
        sys.exit(f"client asset was not served ({status})")
    print("page ok")

    status, _, _ = request(opener, base + "/metrics")
    if status != 404:
        sys.exit(f"/metrics on the edge returned {status}")
    if "db_pool_connections" not in server_metrics(path):
        sys.exit("server /metrics is not Prometheus text")
    print("metrics hidden")

    for service, published in (("postgres", "5432"), ("redis", "6379"), ("garage", "9000"), ("server", "8080")):
        assert_private(path, service, published)
    print("ports ok")

    logs = compose(path, "logs", "server")
    if "migrations applied" not in logs.stdout and "migrations applied" not in logs.stderr:
        sys.exit("server log has no migrations applied")
    print("migrations ok")

    suffix = os.urandom(4).hex()
    username = f"deploy{suffix}"
    password = os.urandom(12).hex()
    auth = api(
        opener,
        base,
        "POST",
        "/auth/register",
        payload={
            "username": username,
            "email": f"{username}@example.com",
            "password": password,
        },
    )
    token = auth["access_token"]
    guild = api(opener, base, "POST", "/guilds", token, {"name": "Стенд"})
    channel = api(
        opener,
        base,
        "POST",
        f"/guilds/{guild['id']}/channels",
        token,
        {"name": "общий", "kind": "text"},
    )
    message = api(
        opener,
        base,
        "POST",
        f"/channels/{channel['id']}/messages",
        token,
        {"content": "проверка стенда"},
    )
    if message["content"] != "проверка стенда":
        sys.exit("message body mismatch")
    if "http_requests" not in server_metrics(path):
        sys.exit("chat request was not counted")
    print("chat ok")

    websocket_ready(context, host, port, token)
    print("socket ok")

    ticket = api(
        opener,
        base,
        "POST",
        f"/channels/{channel['id']}/attachments",
        token,
        {"filename": "pixel.png", "content_type": "image/png", "size_bytes": len(PNG)},
    )
    put_status, _, put_body = request(
        opener,
        ticket["upload_url"],
        method="PUT",
        body=PNG,
        headers={"content-type": "image/png"},
    )
    if put_status >= 300:
        sys.exit(f"upload PUT -> {put_status} {put_body[:300]!r}")
    posted = api(
        opener,
        base,
        "POST",
        f"/channels/{channel['id']}/messages",
        token,
        {"content": "", "attachment_ids": [ticket["id"]]},
    )
    url = posted["attachments"][0]["url"]
    got_status, got_headers, got_body = request(opener, url)
    disposition = got_headers.get("content-disposition", "")
    got_type = got_headers.get("content-type", "")
    if got_status != 200 or got_body != PNG or not got_type.startswith("image/png") or "attachment" not in disposition:
        sys.exit(f"download mismatch status={got_status} type={got_type} disposition={disposition}")
    print("upload ok")

    if not fresh_restore:
        return

    avatar_ticket = api(opener, base, "POST", "/users/@me/avatar", token,
                        {"content_type": "image/png", "size_bytes": len(PNG)})
    status, _, _ = request(opener, avatar_ticket["upload_url"], method="PUT",
                           body=PNG, headers={"content-type": "image/png"})
    if status >= 300:
        sys.exit(f"avatar upload failed: {status}")
    avatar = api(opener, base, "POST", "/users/@me/avatar/complete", token,
                 {"id": avatar_ticket["id"], "content_type": "image/png", "size_bytes": len(PNG)})
    status, _, payload = request(opener, avatar["avatar_url"])
    if status != 200 or payload != PNG:
        sys.exit("avatar did not load before backup")

    env = {**os.environ, "ENV_FILE": str(path)}
    backup = subprocess.run(["./backup.sh"], cwd=ROOT, text=True, capture_output=True, env=env, check=True)
    bundle = Path(backup.stdout.strip().splitlines()[-1])
    try:
        if not bundle.is_absolute() or (bundle / "db.sql").stat().st_size < 1000:
            sys.exit("backup did not produce a bundle with a plausible SQL dump")
        print("paired backup ok")

        # Only disposable_restore() calls this; destroy both data stores to ensure
        # that neither an old Garage volume nor a prior DB masks a bad backup.
        compose(path, "down", "-v")
        compose(path, "up", "-d", "--wait", "postgres")
        subprocess.run(["./restore.sh", str(bundle)], cwd=ROOT, text=True, capture_output=True,
                       env={**env, "RESTORE_CONFIRM": "yes"}, check=True)

        # Fresh Caddy volume means a different local CA.
        opener = urllib.request.build_opener(urllib.request.HTTPSHandler(context=copy_ca(path)))
        wait_ready(opener, base)
        login = api(opener, base, "POST", "/auth/login", payload={"login": username, "password": password})
        if login["user"]["username"] != username:
            sys.exit("restored user mismatch")
        token = login["access_token"]
        history = api(opener, base, "GET", f"/channels/{channel['id']}/messages", token)
        restored = next((m for m in history["messages"] if m["id"] == posted["id"]), None)
        if not restored or not restored["attachments"]:
            sys.exit("restored message or attachment metadata missing")
        status, headers, payload = request(opener, restored["attachments"][0]["url"])
        if status != 200 or payload != PNG or "attachment" not in headers.get("content-disposition", ""):
            sys.exit("restored attachment bytes or download headers mismatch")
        profile = api(opener, base, "GET", "/users/@me", token)
        if not profile.get("avatar_url"):
            sys.exit("restored avatar metadata missing")
        status, _, payload = request(opener, profile["avatar_url"])
        if status != 200 or payload != PNG:
            sys.exit("restored avatar bytes mismatch")
        print("fresh-stack restore ok: login, attachment and avatar")
    finally:
        if bundle.parent == ROOT / "backups" and bundle.is_dir():
            shutil.rmtree(bundle)


def disposable_restore() -> None:
    # A new random project and env. Never load .env/local.env for this exercise.
    with tempfile.TemporaryDirectory(prefix="voicechach-restore-") as tmp:
        path = Path(tmp) / "smoke.env"
        subprocess.run(["./init-env.sh", str(path), "local"], cwd=ROOT, check=True)
        with socket.socket() as http, socket.socket() as https:
            http.bind(("127.0.0.1", 0))
            https.bind(("127.0.0.1", 0))
            http_port, https_port = http.getsockname()[1], https.getsockname()[1]
        project = "voicechach-restore-" + os.urandom(8).hex()
        replacements = {"COMPOSE_PROJECT_NAME": project, "HTTP_PORT": str(http_port),
                        "HTTPS_PORT": str(https_port), "PUBLIC_URL": f"https://localhost:{https_port}"}
        lines = path.read_text().splitlines()
        path.write_text("\n".join(
            f"{key}={replacements[key]}" if (key := line.partition("=")[0]) in replacements else line
            for line in lines
        ) + "\n")
        # Compose CLI env wins over --env-file, including production settings.
        # Test exactly the generated values even if the caller exported overrides.
        previous = {key: os.environ.pop(key) for key in load_env(path) if key in os.environ}
        try:
            compose(path, "up", "-d", "--build", "--wait")
            smoke(path, fresh_restore=True)
        finally:
            try:
                compose(path, "down", "-v")
            finally:
                os.environ.update(previous)


def main() -> None:
    if sys.argv[1:] == ["--fresh-restore"]:
        disposable_restore()
    elif not sys.argv[1:]:
        smoke(env_file())
    else:
        sys.exit("usage: smoke.py [--fresh-restore]")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        detail = (error.stderr or error.stdout or "").strip()
        sys.exit(detail or f"command failed: {error.cmd}")
