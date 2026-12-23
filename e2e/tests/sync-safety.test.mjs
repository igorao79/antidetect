// What the sync must never lose or bring back (fork): two histories of one
// profile, a delete the server missed, and a route whose sharing stopped.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import en from "../../src/i18n/locales/en.json" with { type: "json" };
import { appFromEnvironment } from "../lib/app.mjs";
import { TEST_BROWSER_VERSION, TEST_IDENTITY_ID } from "../lib/fixtures.mjs";
import { serverThatCanGo } from "../lib/sync-relay.mjs";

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

/** Whether an object under `prefix` on the test server says `text`. */
async function remoteSays(prefix, text) {
  for (const key of await remoteKeys(prefix)) {
    const response = await fetch(`${syncUrl}/v1/objects/presign-download`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${syncToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({ key, expiresIn: 300 }),
    });
    const { url } = await response.json();
    if ((await (await fetch(url)).text()) === text) return true;
  }
  return false;
}

const waitFor = (app, callback, description, timeoutMs = 60_000) =>
  app.waitFor(callback, { description, timeoutMs, intervalMs: 250 });

async function configureSync(app, url = syncUrl) {
  await app.invoke("save_sync_settings", { syncServerUrl: url, syncToken });
  await app.invoke("restart_sync_service");
}

const createProfile = (app, name) =>
  app.invoke("create_browser_profile_new", {
    name,
    browserStr: "wayfern",
    version: TEST_BROWSER_VERSION,
    releaseType: "stable",
    proxyId: null,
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
    await waitFor(
      deviceB,
      () => remoteSays(`snapshots/profiles/${id}/`, "what A did, longer"),
      "A's history is put aside as a restore point",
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
  const server = await serverThatCanGo(syncUrl);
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
  // The link is printed a moment before the server listens.
  const deadline = Date.now() + 30_000;
  while (!(await fetch(url).catch(() => null))) {
    if (Date.now() > deadline) throw new Error(`Not listening: ${output}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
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
    // A new profile is refused a proxy that does not answer, so it comes after.
    const withProxy = async (name, proxyId) => {
      const profile = await createProfile(app, name);
      await app.invoke("update_profile_proxy", {
        profileId: profile.id,
        proxyId,
      });
      return profile;
    };
    const first = await withProxy("First Shared", own.id);
    const second = await withProxy("Second Shared", shared.id);
    const third = await withProxy("Third Shared", shared.id);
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

const profileOn = async (app, id) =>
  (await app.invoke("list_browser_profiles")).find((item) => item.id === id);
const opensWith = (app, profileId, password) =>
  app.invoke("verify_profile_password", { profileId, password }).then(
    () => true,
    () => false,
  );
/** The marker every seal writes anew, so equal ones mean the same files. */
const sealOf = async (app, id) => {
  const marker = path.join(
    app.dataRoot,
    "data",
    "profiles",
    id,
    "profile",
    ".donut-pw-verify",
  );
  return (await readFile(marker).catch(() => Buffer.of())).toString("hex");
};

test("a password set, changed and removed on one device follows to the other", async () => {
  assert.ok(syncUrl && syncToken, "Sync infrastructure was not started");
  const readable = "readable by anyone";
  const [first, second] = ["the first password", "the second password"];
  const deviceA = appFromEnvironment("sync-password-a");
  const deviceB = appFromEnvironment("sync-password-b");
  // Asking with a password in a loop would run into the lockout.
  const sameSeal = (id) => async () =>
    (await sealOf(deviceA, id)) === (await sealOf(deviceB, id));
  try {
    await Promise.all([deviceA.start(), deviceB.start()]);
    await Promise.all([configureSync(deviceA), configureSync(deviceB)]);
    const { id } = await createProfile(deviceA, "Sealed Elsewhere");
    await writePreferences(deviceA, id, readable);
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
        (await readFile(preferencesOf(deviceB, id), "utf8").catch(
          () => null,
        )) === readable,
      "device B downloads",
    );
    // A cache never syncs, and says as much about the profile as the rest.
    const cache = path.join(
      path.dirname(preferencesOf(deviceB, id)),
      "Cache",
      "Cache_Data",
      "f_000001",
    );
    await mkdir(path.dirname(cache), { recursive: true });
    await writeFile(cache, readable);

    await deviceA.invoke("set_profile_password", {
      profileId: id,
      password: first,
    });
    await deviceA.invoke("request_profile_sync", { profileId: id });
    const folderOnB = path.join(deviceB.dataRoot, "data", "profiles", id);
    await waitFor(
      deviceB,
      async () =>
        (await profileOn(deviceB, id))?.password_protected === true &&
        (await filesSaying(folderOnB, readable)) === 0,
      "B holds sealed files only",
    );
    await waitFor(deviceB, sameSeal(id), "B has A's password and files");
    assert.equal(await opensWith(deviceB, id, first), true);
    assert.equal(await opensWith(deviceB, id, second), false);

    await deviceA.invoke("change_profile_password", {
      profileId: id,
      oldPassword: first,
      newPassword: second,
    });
    await deviceA.invoke("request_profile_sync", { profileId: id });
    await waitFor(deviceB, sameSeal(id), "B follows the changed password");
    assert.equal(await opensWith(deviceB, id, second), true);
    assert.equal(await opensWith(deviceB, id, first), false);

    await deviceA.invoke("remove_profile_password", {
      profileId: id,
      password: second,
    });
    await deviceA.invoke("request_profile_sync", { profileId: id });
    await waitFor(
      deviceB,
      async () =>
        (await readFile(preferencesOf(deviceB, id), "utf8").catch(
          () => null,
        )) === readable,
      "B gets the readable files back",
    );
    // A record from elsewhere never lifts a protection; the person here does.
    if ((await profileOn(deviceB, id)).password_protected) {
      await deviceB.invoke("remove_profile_password", {
        profileId: id,
        password: second,
      });
    }
    assert.equal((await profileOn(deviceB, id)).password_protected, false);
    assert.equal(await readFile(preferencesOf(deviceB, id), "utf8"), readable);
  } catch (error) {
    await deviceA.capture("failure-a");
    await deviceB.capture("failure-b");
    throw error;
  } finally {
    await Promise.all([deviceA.close(), deviceB.close()]);
  }
});

test("a password changed or set on one device outlives what the other did offline", async () => {
  assert.ok(syncUrl && syncToken, "Sync infrastructure was not started");
  const [first, second] = ["the first password", "the second password"];
  const usedOnB = "a sealed file B wrote";
  const deviceA = appFromEnvironment("sync-password-offline-a");
  const deviceB = appFromEnvironment("sync-password-offline-b");
  const server = await serverThatCanGo(syncUrl);
  const sameSeal = (id) => async () => {
    const [onA, onB] = await Promise.all([
      sealOf(deviceA, id),
      sealOf(deviceB, id),
    ]);
    return onA !== "" && onA === onB;
  };
  const nameOn = async (app, id) => (await profileOn(app, id))?.name;
  const syncUp = async (id) => {
    const before = await lastSync(deviceA, id);
    await deviceA.invoke("request_profile_sync", { profileId: id });
    await waitFor(
      deviceA,
      async () => (await lastSync(deviceA, id)) !== before,
      "device A uploads the password",
    );
  };
  // Later than what A did: the record of the last edit wins.
  const renameOffline = async (id, newName) => {
    await new Promise((resolve) => setTimeout(resolve, 1_100));
    await deviceB.invoke("rename_profile", { profileId: id, newName });
  };
  try {
    await Promise.all([deviceA.start(), deviceB.start()]);
    await Promise.all([
      configureSync(deviceA),
      configureSync(deviceB, server.url),
    ]);
    const changed = await createProfile(deviceA, "Changed Elsewhere");
    const set = await createProfile(deviceA, "Set Elsewhere");
    for (const { id } of [changed, set]) {
      await writePreferences(deviceA, id, "the same on both");
    }
    await deviceA.invoke("set_profile_password", {
      profileId: changed.id,
      password: first,
    });
    for (const { id } of [changed, set]) {
      await deviceA.invoke("set_profile_sync_mode", {
        profileId: id,
        syncMode: "Regular",
      });
    }
    await waitFor(
      deviceA,
      async () =>
        (await lastSync(deviceA, changed.id)) != null &&
        (await lastSync(deviceA, set.id)) != null,
      "device A uploads both",
    );
    await deviceB.invoke("restart_sync_service");
    await waitFor(deviceB, sameSeal(changed.id), "B has the sealed files");
    await waitFor(
      deviceB,
      async () =>
        (await lastSync(deviceB, changed.id)) != null &&
        (await lastSync(deviceB, set.id)) != null,
      "device B is level with A",
    );
    assert.equal(await opensWith(deviceB, changed.id, first), true);

    server.setAway(true);
    await deviceA.invoke("change_profile_password", {
      profileId: changed.id,
      oldPassword: first,
      newPassword: second,
    });
    await syncUp(changed.id);
    await deviceA.invoke("set_profile_password", {
      profileId: set.id,
      password: first,
    });
    await syncUp(set.id);

    // B renames both, uses the sealed one, and gets a password wrong.
    await renameOffline(changed.id, "Changed And Renamed");
    await renameOffline(set.id, "Set And Renamed");
    assert.equal(await opensWith(deviceB, changed.id, second), false);
    await writeFile(
      path.join(
        deviceB.dataRoot,
        "data",
        "profiles",
        changed.id,
        "profile",
        "b".repeat(32),
      ),
      usedOnB,
    );

    server.setAway(false);
    await deviceB.invoke("restart_sync_service");
    await waitFor(deviceB, sameSeal(changed.id), "B takes the new password");
    await waitFor(deviceB, sameSeal(set.id), "B takes the sealed files");
    const kept = path.join(deviceB.dataRoot, "data", "local-backups");
    assert.equal(await filesSaying(kept, usedOnB), 1, "B's copy is put aside");
    assert.equal(
      await filesSaying(
        path.join(deviceB.dataRoot, "data", "profiles"),
        usedOnB,
      ),
      0,
    );
    await waitFor(
      deviceA,
      async () =>
        (await nameOn(deviceA, changed.id)) === "Changed And Renamed" &&
        (await nameOn(deviceA, set.id)) === "Set And Renamed",
      "A gets the names",
    );
    await waitFor(
      deviceB,
      async () => (await profileOn(deviceB, set.id)).password_protected,
      "B knows the profile has a password",
    );
    for (const app of [deviceA, deviceB]) {
      assert.equal(await opensWith(app, changed.id, second), true);
      assert.equal(await opensWith(app, changed.id, first), false);
      assert.equal(await opensWith(app, set.id, first), true);
    }
  } catch (error) {
    await deviceA.capture("failure-a");
    await deviceB.capture("failure-b");
    throw error;
  } finally {
    await Promise.all([deviceA.close(), deviceB.close()]);
    await server.close();
  }
});

test("the owner of an Owl server reads who tried to open a shared profile and nothing of a private one", async () => {
  const owner = appFromEnvironment("sync-journal-owner");
  // A launch stops at the route check, past the lock, so no browser starts.
  const member = appFromEnvironment("sync-journal-member", {
    extraEnv: { OWL_ALLOW_DIRECT_LAUNCH: "0" },
  });
  let owl;
  try {
    await Promise.all([owner.start(), member.start()]);
    owl = await startOwlServer(path.join(owner.dataRoot, "owl-server"));
    await owner.invoke("join_workspace", { link: owl.link, name: "Owner" });
    const { link } = await owner.invoke("create_workspace_invite");
    await member.invoke("join_workspace", { link, name: "Anna" });
    const journal = async (filter = {}) =>
      (
        await owner.invoke("list_workspace_activity", {
          cursor: null,
          limit: 200,
          filter,
        })
      ).items;

    const shared = await createProfile(owner, "Shop 1");
    const secret = await createProfile(owner, "Private 1");
    await owner.invoke("rename_profile", {
      profileId: secret.id,
      newName: "Private 2",
    });
    await owner.invoke("set_profile_sync_mode", {
      profileId: shared.id,
      syncMode: "Regular",
    });
    await waitFor(
      member,
      async () => Boolean(await profileOn(member, shared.id)),
      "the member gets the shared profile",
    );
    const refused = await member.invokeError("launch_browser_profile", {
      profile: await profileOn(member, shared.id),
      url: null,
    });
    assert.match(refused, /PROFILE_ROUTE_REQUIRED/);

    await waitFor(
      owner,
      async () =>
        (await journal()).some(
          (item) => item.action === "profile.launch_failed",
        ),
      "the server writes the attempt down",
    );
    const members = await owner.invoke("list_workspace_members");
    const anna = members.find((item) => item.name === "Anna");
    const attempt = await journal({
      actorUserId: anna.id,
      targetType: "profile",
    });
    assert.deepEqual(
      attempt.map((item) => [
        item.actor.email,
        item.action,
        item.target.id,
        item.target.name,
      ]),
      [["Anna", "profile.launch_failed", shared.id, "Shop 1"]],
    );

    // An edit only the app knows about is reported by it.
    await owner.invoke("rename_profile", {
      profileId: shared.id,
      newName: "Shop 2",
    });
    await waitFor(
      owner,
      async () =>
        (await journal({ action: "profile.rename" })).some(
          (item) => item.target.name === "Shop 2",
        ),
      "the rename is reported",
    );
    const everything = JSON.stringify(await journal());
    assert.ok(!everything.includes(secret.id), "a private profile stays out");
    assert.ok(!everything.includes("Private"));

    assert.match(
      await member.invokeError("list_workspace_activity", { cursor: null }),
      /"code":"WORKSPACE_OWNER_ONLY"/,
    );
  } catch (error) {
    await Promise.all([owner.capture("failure"), member.capture("failure")]);
    throw error;
  } finally {
    await Promise.all([owner.close(), member.close()]);
    await owl?.close();
  }
});

test("a shared profile restored from the trash under another Owl server waits for its own", async () => {
  const app = appFromEnvironment("sync-trash-servers");
  const servers = [];
  try {
    await app.start();
    const joined = async (name) => {
      const server = await startOwlServer(path.join(app.dataRoot, name));
      servers.push(server);
      await app.invoke("join_workspace", { link: server.link, name: "Owner" });
      const { sync_token: token } = await app.invoke("get_sync_settings");
      return (prefix) => remoteKeys(prefix, { url: server.url, token });
    };
    const keysOnFirst = await joined("owl-first");
    const { server: first } = await app.invoke("get_workspace");
    const { id } = await createProfile(app, "Shop 1");
    await app.invoke("set_profile_sync_mode", {
      profileId: id,
      syncMode: "Regular",
    });
    const metadata = `profiles/${id}/metadata.json`;
    const isOnFirst = async () =>
      (await keysOnFirst(`profiles/${id}/`)).includes(metadata);
    await waitFor(app, isOnFirst, "the profile is on its server");
    await app.invoke("delete_profile", { profileId: id });
    await waitFor(
      app,
      async () => !(await isOnFirst()),
      "the deletion reaches the server",
    );

    const keysOnSecond = await joined("owl-second");
    const [trashed] = await app.invoke("list_trashed_profiles");
    assert.equal(trashed.syncs_elsewhere, true);
    const restored = await app.invoke("restore_trashed_profile", {
      profileId: id,
    });
    assert.equal(restored.sync_mode, "Disabled");

    await app.invoke("switch_workspace", { server: first });
    await waitFor(
      app,
      async () =>
        (await isOnFirst()) &&
        (await profileOn(app, id))?.sync_mode === "Regular",
      "the profile syncs with its own server again",
    );
    assert.deepEqual(await keysOnSecond(`profiles/${id}/`), []);
  } catch (error) {
    await app.capture("failure");
    throw error;
  } finally {
    await app.close();
    for (const server of servers) await server.close();
  }
});

test("a read-only key of an Owl server reads the team and changes nothing", async () => {
  const app = appFromEnvironment("sync-read-key");
  let owl;
  try {
    await app.start();
    owl = await startOwlServer(path.join(app.dataRoot, "owl-server"));
    await app.invoke("join_workspace", { link: owl.link, name: "Owner" });
    const key = await app.invoke("create_workspace_api_key", {
      name: "Report",
      scope: "read",
    });
    const listed = await app.invoke("list_workspace_api_keys");
    assert.deepEqual(
      listed.map((item) => [item.name, item.scope, item.stored]),
      [["Report", "read", true]],
    );
    const check = await app.invoke("check_workspace_api_key", {
      id: listed[0].id,
    });
    assert.equal(check.authorized, true);

    const ask = async (method, route) =>
      (
        await fetch(`${owl.url}${route}`, {
          method,
          headers: { authorization: `Bearer ${key}` },
        })
      ).status;
    for (const route of ["me", "members", "profiles", "profile-locks"]) {
      assert.equal(await ask("GET", `/v1/${route}`), 200, route);
    }
    for (const [method, route] of [
      ["POST", "/v1/invites"],
      ["DELETE", "/v1/members/someone"],
      ["GET", "/v1/activity"],
      ["GET", "/v1/api-keys"],
      ["POST", "/v1/objects/list"],
    ]) {
      assert.equal(await ask(method, route), 403, `${method} ${route}`);
    }
    assert.deepEqual(await app.invoke("list_workspace_invites"), []);
  } catch (error) {
    await app.capture("failure");
    throw error;
  } finally {
    await app.close();
    await owl?.close();
  }
});

test("an earlier version brought back in the interface reaches every member, and waits while one has the profile open", async () => {
  const deviceA = appFromEnvironment("sync-versions-a");
  const deviceB = appFromEnvironment("sync-versions-b");
  let owl;
  try {
    await Promise.all([deviceA.start(), deviceB.start()]);
    owl = await startOwlServer(path.join(deviceA.dataRoot, "owl-server"));
    await deviceA.invoke("join_workspace", { link: owl.link, name: "Alma" });
    const { link } = await deviceA.invoke("create_workspace_invite");
    await deviceB.invoke("join_workspace", { link, name: "Bella" });
    const { sync_token: tokenOfB } = await deviceB.invoke("get_sync_settings");

    const { id } = await createProfile(deviceA, "Has Versions");
    const reaches = (app, text, who) =>
      waitFor(
        app,
        async () =>
          (await readFile(preferencesOf(app, id), "utf8").catch(() => null)) ===
          text,
        who,
      );
    const change = async (app, text) => {
      await writePreferences(app, id, text);
      await app.invoke("request_profile_sync", { profileId: id });
    };
    const versions = () =>
      deviceA.invoke("list_restore_points", { profileId: id });
    const held = (method) =>
      fetch(`${owl.url}/v1/profile-locks/${id}`, {
        method,
        headers: { Authorization: `Bearer ${tokenOfB}` },
      });
    const lease = async (action, body) => {
      const answer = await fetch(`${owl.url}/v1/locks/${action}`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${tokenOfB}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({ profileRoot: `profiles/${id}/`, ...body }),
      });
      assert.ok(answer.ok, `${action}: ${answer.status}`);
      return answer.json();
    };

    await writePreferences(deviceA, id, "what A made");
    await deviceA.invoke("set_profile_sync_mode", {
      profileId: id,
      syncMode: "Regular",
    });
    await waitFor(
      deviceA,
      async () => (await lastSync(deviceA, id)) != null,
      "A shares the profile",
    );
    const version = await deviceA.invoke("create_restore_point", {
      profileId: id,
    });
    await reaches(deviceB, "what A made", "B gets the profile");
    await change(deviceB, "what B changed it to");
    await reaches(deviceA, "what B changed it to", "A gets B's change");

    const bringBack = async () => {
      await deviceA.clickSelector(
        `[data-point="${version.id}"] [data-slot="restore-point-restore"]`,
      );
      await deviceA.clickTextIn(
        '[data-slot="dialog-content"]',
        en.restorePoints.restore,
      );
    };
    await deviceA.execute(
      `document.querySelector('[data-table-row="${id}"]').dispatchEvent(
         new MouseEvent("contextmenu", { bubbles: true, clientX: 200, clientY: 200 }),
       );`,
    );
    await deviceA.clickSelector('[data-slot="profile-row-versions"]');
    await deviceA.waitForText(en.restorePoints.kind.manual);

    // B has it open.
    assert.equal((await held("POST")).status, 200);
    await bringBack();
    await deviceA.waitForText(
      en.backendErrors.profileLockedByMember.replace("{{email}}", "Bella"),
    );
    assert.equal(
      (await versions()).some((item) => item.kind === "before"),
      false,
      "nothing was begun",
    );
    assert.equal(
      await readFile(preferencesOf(deviceA, id), "utf8"),
      "what B changed it to",
    );

    assert.equal((await held("DELETE")).status, 204);
    await waitFor(
      deviceA,
      async () =>
        !(await deviceA.invoke("get_team_locks")).some(
          (lock) => lock.profileId === id,
        ),
      "A hears that B closed it",
    );

    // A computer that is still sending what its session changed.
    const { token } = await lease("acquire", {
      deviceId: "another-computer",
      deviceName: "Bella's laptop",
    });
    await bringBack();
    await deviceA.waitForText(
      en.backendErrors.profileLeaseHeld
        .split("{{time}}")[0]
        .replace("{{device}}", "Bella's laptop"),
    );
    assert.equal(
      await readFile(preferencesOf(deviceA, id), "utf8"),
      "what B changed it to",
    );
    await lease("release", { token });

    await bringBack();
    await deviceA.waitForText(en.restorePoints.restored);
    await deviceA.waitForText(en.restorePoints.kind.before);
    await reaches(deviceA, "what A made", "A has the earlier version");
    await reaches(deviceB, "what A made", "B gets the earlier version");

    // B works on a copy of its own while the version is brought back again.
    await deviceB.close();
    await writePreferences(deviceB, id, "what B did offline");
    await change(deviceA, "what A did next");
    await deviceA.invoke("restore_restore_point", {
      profileId: id,
      id: version.id,
    });
    await deviceB.start();
    await reaches(deviceB, "what A made", "B takes the version, not its copy");
    assert.equal(
      await filesSaying(
        path.join(deviceB.dataRoot, "data", "local-backups"),
        "what B did offline",
      ),
      1,
      "B's own copy is put aside",
    );
    assert.equal(
      await readFile(preferencesOf(deviceA, id), "utf8"),
      "what A made",
    );

    // Five restores in a row, each over something new, and the work from
    // before the first of them can still be brought back.
    const goBackTo = (point) =>
      deviceA.invoke("restore_restore_point", { profileId: id, id: point.id });
    const replaced = async () =>
      (await versions()).filter((item) => item.kind === "before");
    const known = new Set((await replaced()).map((item) => item.id));
    await change(deviceA, "work worth keeping");
    await reaches(deviceB, "work worth keeping", "B gets A's work");
    await goBackTo(version);
    await reaches(deviceB, "what A made", "B follows the first restore");
    const [work, ...more] = (await replaced()).filter(
      (item) => !known.has(item.id),
    );
    assert.ok(work, "the work was kept");
    assert.equal(more.length, 0, "one restore keeps one version");
    // The files are those of a version that is kept already.
    const count = (await replaced()).length;
    await goBackTo(version);
    assert.equal((await replaced()).length, count, "nothing new to keep");
    for (const attempt of ["third", "fourth", "fifth"]) {
      await change(deviceA, `the ${attempt} attempt`);
      await reaches(deviceB, `the ${attempt} attempt`, `B gets the ${attempt}`);
      await goBackTo(version);
      await reaches(deviceB, "what A made", `B follows the ${attempt} restore`);
    }
    assert.ok(
      (await replaced()).some((item) => item.id === work.id),
      "the work is still offered",
    );
    await goBackTo(work);
    await reaches(deviceA, "work worth keeping", "A has the work again");
    await reaches(deviceB, "work worth keeping", "B has the work again");

    // The one who shared it deletes versions; another member does not.
    const refused = await deviceB.invokeError("delete_restore_point", {
      profileId: id,
      id: version.id,
    });
    assert.match(String(refused), /RESTORE_POINT_NOT_YOURS/);
    await deviceA.invoke("delete_restore_point", {
      profileId: id,
      id: version.id,
    });
    assert.equal(
      (await versions()).some((item) => item.id === version.id),
      false,
    );
  } catch (error) {
    await deviceA.capture("failure-a");
    await deviceB.capture("failure-b");
    throw error;
  } finally {
    await Promise.all([deviceA.close(), deviceB.close()]);
    await owl?.close();
  }
});
