"""Create isolated fixtures on the local chat API."""
import json
from urllib.request import Request, urlopen
from uuid import uuid4


def request(method, path, token=None, **payload):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = json.dumps(payload).encode() if method != "GET" else None
    request = Request("http://127.0.0.1:8080" + path, data, headers, method=method)
    with urlopen(request, timeout=10) as response:
        return json.load(response)


def post(path, token=None, **payload):
    return request("POST", path, token, **payload)


def register():
    name = "turn" + uuid4().hex[:10]
    return post(
        "/auth/register", username=name, email=f"{name}@example.com", password=uuid4().hex
    )["access_token"]
