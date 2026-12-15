"""Create isolated fixtures on the local chat API."""
import json
from urllib.request import Request, urlopen
from uuid import uuid4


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
