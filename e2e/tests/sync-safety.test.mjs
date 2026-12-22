// What the sync must never lose or bring back (fork): two histories of one
// profile, a delete the server missed, and a route whose sharing stopped.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { appFromEnvironment } from "../lib/app.mjs";
import { TEST_BROWSER_VERSION, TEST_IDENTITY_ID } from "../lib/fixtures.mjs";

const syncUrl = process.env.DONUT_E2E_SYNC_URL;
const syncToken = process.env.DONUT_E2E_SYNC_TOKEN;
const serverMain = fileURLToPath(
  new URL("../../donut-sync/dist/main.js", import.meta.url),
);

async function remoteKeys(prefix, { url = syncUrl, token = syncToken } = {}) {
  const response = await fetch(`${url}/v1/objects/list`, {
    method: "POST",
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({ prefix, maxKeys: 1000, continuationToken: null }),
  });
  assert.equal(response.ok, true, `list answered ${response.status}`);
  return (await response.json()).objects.map((object) => object.key);
}

const waitFor = (app, callback, description, timeoutMs = 60_000) =>
  app.waitFor(callback, { description, timeoutMs, intervalMs: 250 });

async function configureSync(app, url = syncUrl) {
  await app.invoke("save_sync_settings", { syncServerUrl: url, syncToken });
  await app.invoke("restart_sync_service");
}

const createProfile = (app, name, proxyId = null) =>
  app.invoke("create_browser_profile_new", {
    name,
    browserStr: "wayfern",
    version: TEST_BROWSER_VERSION,
    releaseType: "stable",
    proxyId,
    vpnId: null,
    wayfernConfig: { identity_id: TEST_IDENTITY_ID },
    groupId: null,
    ephemeral: false,
    dnsBlocklist: null,
    launchHook: null,
  });

const createProxy = (app, name, password = null) =>
  app.invoke("create_stored_proxy", {
    name,
    proxySettings: {
      proxy_type: "http",
      host: "127.0.0.1",
      port: 8091,
      username: password ? "user" : null,
      password,
    },
  });

const preferencesOf = (app, profileId) =>
  path.join(
    app.dataRoot,
    "data",
    "profiles",
    profileId,
    "profile",
    "Default",
    "Preferences",
  );

async function writePreferences(app, profileId, text) {
  const file = preferencesOf(app, profileId);
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, text);
}

const lastSync = async (app, profileId) =>
  (await app.invoke("list_browser_profiles")).find(
    (item) => item.id === profileId,
  )?.last_sync;

/** Every file under `folder` whose text is `text`. */
async function filesSaying(folder, text) {
  const entries = await readdir(folder, {
    recursive: true,
    withFileTypes: true,
  }).catch(() => []);
  const files = entries.filter((entry) => entry.isFile());
  const read = await Promise.all(
    files.map((entry) =>
      readFile(path.join(entry.parentPath, entry.name), "utf8"),
    ),
  );
  return read.filter((content) => content === text).length;
}

/** The sync server behind a switch: `away` drops every connection. */
async function serverThatCanGo() {
  let away = false;
  const relay = createServer(async (request, response) => {
    if (away) {
      request.socket.destroy();
      return;
    }
    try {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = Buffer.concat(chunks);
      const upstream = await fetch(`${syncUrl}${request.url}`, {
        method: request.method,
        headers: {
          authorization: request.headers.authorization ?? "",
          "content-type": "application/json",
        },
        ...(body.length ? { body } : {}),
        signal: AbortSignal.timeout(10_000),
      });
      response.writeHead(upstream.status, {
        "content-type": "application/json",
      });
      response.end(await upstream.text());
    } catch {
      if (!response.headersSent) response.writeHead(502);
      response.end();
    }
  });
  await new Promise((resolve) => relay.listen(0, "127.0.0.1", resolve));
  return {
    url: `http://127.0.0.1:${relay.address().port}`,
    setAway(value) {
      away = value;
      if (value) relay.closeAllConnections();
    },
    async close() {
      relay.closeAllConnections();
      await new Promise((resolve) => relay.close(resolve));
    },
  };
}

test("a profile changed on two devices keeps this device's copy and puts the other aside", async () => {
  assert.ok(syncUrl && syncToken, "Sync infrastructure was not started");
  const deviceA = appFromEnvironment("sync-two-histories-a");
  const deviceB = appFromEnvironment("sync-two-histories-b");
  try {
    await Promise.all([deviceA.start(), deviceB.start()]);
    await Promise.all([configureSync(deviceA), configureSync(deviceB)]);
    const { id } = await createProfile(deviceA, "Two Histories");
    await writePreferences(deviceA, id, "the common start");
    await deviceA.invoke("set_profile_sync_mode", {
      profileId: id,
      syncMode: "Regular",
    });
    await waitFor(
      deviceA,
      async () => (await lastSync(deviceA, id)) != null,
      "device A uploads",
    );
    await deviceB.invoke("restart_sync_service");
    await waitFor(
      deviceB,
      async () =>
        (await lastSync(deviceB, id)) != null &&
        (await readFile(preferencesOf(deviceB, id), "utf8").catch(
          () => null,
        )) === "the common start",
      "device B downloads",
    );

    // B works on its own copy while it is off the network, A syncs its own.
    await deviceB.close();
    await writePreferences(deviceB, id, "what B did");
    await writePreferences(deviceA, id, "what A did, longer");
    const before = await lastSync(deviceA, id);
    await deviceA.invoke("request_profile_sync", { profileId: id });
    await waitFor(
      deviceA,
      async () => (await lastSync(deviceA, id)) !== before,
      "device A uploads its history",
    );

    await deviceB.start();
    const kept = path.join(deviceB.dataRoot, "data", "local-backups");
    await waitFor(
      deviceB,
      async () => (await filesSaying(kept, "what A did, longer")) > 0,
      "A's history is put aside on B",
    );
    assert.equal(
      await readFile(preferencesOf(deviceB, id), "utf8"),
      "what B did",
      "the copy in use on this device stays",
    );
    await waitFor(
      deviceA,
      async () =>
        (await readFile(preferencesOf(deviceA, id), "utf8")) === "what B did",
      "A follows the copy that stayed",
    );
  } catch (error) {
    await deviceA.capture("failure-a");
    await deviceB.capture("failure-b");
    throw error;
  } finally {
    await Promise.all([deviceA.close(), deviceB.close()]);
  }
});

test("a proxy deleted while the server is away does not come back", async () => {
  assert.ok(syncUrl && syncToken, "Sync infrastructure was not started");
  const app = appFromEnvironment("sync-owed-delete");
  const server = await serverThatCanGo();
  try {
    await app.start();
    await configureSync(app, server.url);
    const proxy = await createProxy(app, "Deleted Offline");
    await app.invoke("set_proxy_sync_enabled", {
      proxyId: proxy.id,
      enabled: true,
    });
    const key = `proxies/${proxy.id}.json`;
    const onServer = async (name) =>
      (await remoteKeys(name)).some((found) => found === name);
    await waitFor(app, () => onServer(key), "the proxy is uploaded");

    server.setAway(true);
    await app.invoke("delete_stored_proxy", { proxyId: proxy.id });
    await app.close();
    assert.equal(await onServer(key), true, "the server missed the delete");

    server.setAway(false);
    await app.start();
    await waitFor(
      app,
      async () =>
        !(await onServer(key)) &&
        (await onServer(`tombstones/proxies/${proxy.id}.json`)),
      "the delete reaches the server",
    );
    assert.equal(
      (await app.invoke("get_stored_proxies")).some(
        (item) => item.id === proxy.id,
      ),
      false,
    );
  } catch (error) {
    await app.capture("failure");
    throw error;
  } finally {
    await app.close();
    await server.close();
  }
});

/** An Owl server of its own, with its files on disk, and its owner's link. */
async function startOwlServer(dataDir) {
  const probe = createServer();
  await new Promise((resolve) => probe.listen(0, "127.0.0.1", resolve));
  const { port } = probe.address();
  await new Promise((resolve) => probe.close(resolve));
  const url = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [serverMain], {
    env: {
      PATH: process.env.PATH,
      NODE_ENV: "production",
      STORAGE: "disk",
      DATA_DIR: dataDir,
      PORT: String(port),
      PUBLIC_URL: url,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  const link = await new Promise((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error(`No owner link: ${output}`)),
      30_000,
    );
    const read = (chunk) => {
      output += chunk;
      const found = /owl:\/\/join\?\S+/.exec(output);
      if (found) {
        clearTimeout(timer);
        resolve(found[0]);
      }
    };
    child.stdout.on("data", read);
    child.stderr.on("data", read);
    child.once("exit", (code) =>
      reject(new Error(`The server stopped with ${code}: ${output}`)),
    );
  });
  return {
    url,
    link,
    async close() {
      if (child.exitCode !== null) return;
      const gone = new Promise((resolve) => child.once("exit", resolve));
      child.kill("SIGTERM");
      await gone;
    },
  };
}

test("stopping a profile's sharing takes its proxy off the Owl server, and sharing again brings it back", async () => {
  const app = appFromEnvironment("sync-withdraw");
  let owl;
  try {
    await app.start();
    owl = await startOwlServer(path.join(app.dataRoot, "owl-server"));
    await app.invoke("join_workspace", { link: owl.link, name: "Owner" });
    const { sync_token: token } = await app.invoke("get_sync_settings");
    const keys = (prefix) => remoteKeys(prefix, { url: owl.url, token });

    const own = await createProxy(app, "Only This Profile", "secret");
    const shared = await createProxy(app, "Two Profiles", "secret");
    const first = await createProfile(app, "First Shared", own.id);
    const second = await createProfile(app, "Second Shared", shared.id);
    const third = await createProfile(app, "Third Shared", shared.id);
    const share = (profileId, syncMode) =>
      app.invoke("set_profile_sync_mode", { profileId, syncMode });
    for (const { id } of [first, second, third]) await share(id, "Regular");
    const has = async (proxy) =>
      (await keys("proxies/")).includes(`proxies/${proxy.id}.json`);
    await waitFor(
      app,
      async () => (await has(own)) && (await has(shared)),
      "both proxies are on the server",
    );

    await share(first.id, "Disabled");
    await share(second.id, "Disabled");
    await waitFor(
      app,
      async () => !(await has(own)),
      "the proxy leaves with its profile",
    );
    assert.equal(await has(shared), true, "another shared profile uses it");
    const stored = await app.invoke("get_stored_proxies");
    assert.equal(
      stored.find((proxy) => proxy.id === own.id)?.sync_enabled,
      false,
      "the proxy stays on this computer",
    );

    await share(first.id, "Regular");
    await waitFor(
      app,
      async () =>
        (await has(own)) &&
        !(await keys("tombstones/proxies/")).includes(
          `tombstones/proxies/${own.id}.json`,
        ),
      "sharing again brings the proxy back for everyone",
    );
  } catch (error) {
    await app.capture("failure");
    throw error;
  } finally {
    await app.close();
    await owl?.close();
  }
});
