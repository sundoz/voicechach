import assert from "node:assert/strict";
import test from "node:test";

function storage() {
  const values = new Map();
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
    removeItem: (key) => values.delete(key),
  };
}

globalThis.window = { addEventListener() {} };
for (const key of ["localStorage", "sessionStorage"]) {
  Object.defineProperty(globalThis, key, { value: storage(), configurable: true });
}
const api = await import("../src/api.ts");
const tokens = (name) => ({ access_token: name, refresh_token: name + "-refresh" });

for (const switchAccount of [false, true]) {
  test(switchAccount ? "late refresh preserves new login" : "late refresh cannot undo logout", async (t) => {
    const pending = Promise.withResolvers();
    const started = Promise.withResolvers();
    t.mock.method(globalThis, "fetch", async (path, options) => {
      switch (path) {
        case "/auth/login":
          return Response.json(tokens(JSON.parse(options.body).login));
        case "/auth/refresh":
          started.resolve();
          return pending.promise;
        case "/auth/logout":
          return new Response(null, { status: 204 });
        default:
          assert.fail(path);
      }
    });
    await api.login("alice", "password");
    const refresh = api.ensureAccess(true);
    await started.promise;
    await api.logout();
    if (switchAccount) await api.login("bob", "password");
    pending.resolve(Response.json(tokens("stale")));
    await assert.rejects(refresh, { status: 401 });
    assert.equal(api.hasRefreshToken(), switchAccount);
    assert.equal(localStorage.getItem("voicechach.refresh"), switchAccount ? "bob-refresh" : null);
    if (switchAccount) assert.equal(await api.ensureAccess(), "bob");
  });
}

test("a request waiting for the refresh lock cannot switch accounts", async (t) => {
  const locked = Promise.withResolvers();
  const release = Promise.withResolvers();
  t.mock.method(navigator.locks, "request", async (_, run) => {
    locked.resolve();
    await release.promise;
    return run();
  });
  let requests = 0;
  t.mock.method(globalThis, "fetch", async (path, options) => {
    if (path === "/auth/login") return Response.json(tokens(JSON.parse(options.body).login));
    requests++;
    return new Response(null, { status: 401 });
  });
  await api.login("alice", "password");
  const pending = api.me();
  await locked.promise;
  await api.login("bob", "password");
  release.resolve();
  await assert.rejects(pending, { status: 401, message: "session changed" });
  assert.equal(requests, 1);
  assert.equal(await api.ensureAccess(), "bob");
});

test("rotation in another tab keeps the same session", async (t) => {
  t.mock.method(navigator.locks, "request", async (_, run) => {
    localStorage.setItem("voicechach.refresh", "rotated");
    return run();
  });
  t.mock.method(globalThis, "fetch", async (path, options) => {
    if (path === "/auth/login") return Response.json(tokens("alice"));
    assert.equal(path, "/auth/refresh");
    assert.equal(JSON.parse(options.body).refresh_token, "rotated");
    return Response.json(tokens("renewed"));
  });
  await api.login("alice", "password");
  assert.equal(await api.ensureAccess(true), "renewed");
});

test("a late successful profile response cannot restore a different login", async (t) => {
  const started = Promise.withResolvers();
  const pending = Promise.withResolvers();
  t.mock.method(globalThis, "fetch", async (path, options) => {
    if (path === "/auth/login") return Response.json(tokens(JSON.parse(options.body).login));
    if (path === "/auth/refresh") return Response.json(tokens("alice"));
    assert.equal(path, "/users/@me");
    started.resolve();
    return pending.promise;
  });
  await api.login("alice", "password");
  const restoring = api.restore();
  await started.promise;
  await api.login("bob", "password");
  pending.resolve(Response.json({ username: "alice" }));
  assert.equal(await restoring, null);
  assert.equal(await api.ensureAccess(), "bob");
});
