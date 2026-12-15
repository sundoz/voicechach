// Короткий прогон отправки сообщений. 201 — ведро пустило, 429 — упёрлись в лимит.
//   k6 run load/messages.js
//   BASE_URL=http://127.0.0.1:8080 k6 run load/messages.js
import http from "k6/http";
import { check, sleep } from "k6";

export const options = {
  vus: 4,
  duration: "10s",
  thresholds: {
    checks: ["rate>0.99"],
  },
};

const base = __ENV.BASE_URL || "http://127.0.0.1:8080";

export function setup() {
  const username = `k6${Date.now()}`;
  const headers = { "Content-Type": "application/json" };
  const registered = http.post(
    `${base}/auth/register`,
    JSON.stringify({
      username,
      email: `${username}@example.com`,
      password: "correct horse battery", // example
    }),
    { headers },
  );
  const token = registered.json("access_token");
  const auth = { headers: { ...headers, Authorization: `Bearer ${token}` } };
  const guild = http.post(`${base}/guilds`, JSON.stringify({ name: "k6" }), auth);
  const channels = http.get(`${base}/guilds/${guild.json("id")}/channels`, auth);
  return { token, channelId: channels.json()[0].id };
}

export default function (data) {
  const res = http.post(
    `${base}/channels/${data.channelId}/messages`,
    JSON.stringify({ content: "load" }),
    {
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${data.token}`,
      },
    },
  );
  check(res, {
    "created or limited": (response) => response.status === 201 || response.status === 429,
  });
  sleep(0.05);
}
