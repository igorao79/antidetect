import { randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { request } from "node:http";
import { join } from "node:path";
import { type OwlServer, type Person, startOwlServer } from "./owl-server.js";

/** What a server does over its life: restore points, health, leaving members
 * and stopping. */
describe("Owl server: running it", () => {
  let server: OwlServer;
  let olga: Person;

  beforeEach(async () => {
    server = await startOwlServer();
    olga = server.member("Olga");
  });
  afterEach(() => server.close());

  const post = (path: string, body: unknown, token = olga.token) =>
    server.call("POST", path, token, body);

  const read = async (key: string) => {
    const { body } = await post("/v1/objects/presign-download", { key });
    const response = await fetch(body.url as string);
    return response.ok ? response.text() : null;
  };

  describe("restore points", () => {
    let id: string;
    let profileRoot: string;
    const snapshots = (route: string, body: object = {}) =>
      post(`/v1/objects/snapshots/${route}`, { profileRoot, ...body });
    const cookies = () => `${profileRoot}files/Default/Cookies`;

    beforeEach(async () => {
      id = randomUUID();
      profileRoot = `profiles/${id}/`;
      for (const [name, body] of [
        ["metadata.json", "{}"],
        ["manifest.json", "{}"],
        ["files/Default/Cookies", "monday"],
      ]) {
        await server.upload(olga.token, `${profileRoot}${name}`, body);
      }
    });

    it("keep a profile's files and put them back", async () => {
      const made = await snapshots("create", { kind: "manual" });
      expect(made).toMatchObject({
        status: 200,
        body: { kind: "manual", files: 1, bytes: 8 },
      });
      await server.upload(olga.token, cookies(), "tuesday");
      await server.upload(olga.token, `${profileRoot}files/new`, "x");

      const point = made.body.id as string;
      expect(await snapshots("restore-files", { id: point })).toEqual({
        status: 200,
        body: {
          ...{ restored: 1, removed: 1, published: true },
          before: expect.objectContaining({ kind: "before", files: 2 }),
        },
      });
      expect(await read(cookies())).toBe("monday");
      const published = await read(`${profileRoot}manifest.json`);
      expect(JSON.parse(published ?? "")).toEqual({
        updatedAt: expect.any(String),
        restoredAt: expect.any(Number),
      });
      expect(await server.exists(`${profileRoot}files/new`)).toBe(false);
      // The app reads the point's own manifest by its key.
      expect(await read(`snapshots/${profileRoot}${point}/manifest.json`)).toBe(
        "{}",
      );

      expect((await snapshots("delete", { id: point })).status).toBe(200);
      expect((await snapshots("list")).body.snapshots).toEqual([
        expect.objectContaining({ kind: "before" }),
      ]);
    });

    it("keep the newest three of each kind", async () => {
      const made: unknown[] = [];
      for (let n = 0; n < 5; n++) {
        made.push((await snapshots("create", { kind: "auto" })).body.id);
      }
      await snapshots("create", { kind: "manual" });
      const { body } = await snapshots("list");
      const kinds = (body.snapshots as Array<{ kind: string }>).map(
        ({ kind }) => kind,
      );
      expect(kinds.sort()).toEqual(["auto", "auto", "auto", "manual"]);
    });

    it("keep what was there before a restore, once", async () => {
      const { body: monday } = await snapshots("create");
      await server.upload(olga.token, cookies(), "tuesday");
      const { body: before } = await snapshots("create", {
        kind: "before",
        keep: monday.id,
      });
      expect(before.kind).toBe("before");
      const done = await snapshots("restore-files", { id: monday.id });
      expect(done.body.before).toMatchObject({ id: before.id });
      await snapshots("restore-files", { id: monday.id });
      expect((await snapshots("list")).body.snapshots).toHaveLength(2);
      expect(
        (await snapshots("create", { kind: "before", keep: "../x" })).status,
      ).toBe(400);
    });

    it("turn a sync away that began before a restore", async () => {
      const { body: point } = await snapshots("create");
      const manifest = `${profileRoot}manifest.json`;
      const link = (key: string, body: object = {}) =>
        post("/v1/objects/presign-upload", { key, ...body });
      const put = async (url: unknown, body: string) => {
        const answer = await fetch(url as string, { method: "PUT", body });
        return { status: answer.status, body: await answer.text() };
      };
      const lastRestore = async () =>
        (await post("/v1/objects/presign-download", { key: manifest })).body
          .lastRestore as number;

      expect(await lastRestore()).toBe(0);
      const early = await link(cookies(), { lastRestore: 0 });
      const other = await link(`${profileRoot}metadata.json`);
      await snapshots("restore-files", { id: point.id });
      expect(await put(early.body.url, "late")).toEqual({
        status: 409,
        body: '{"code":"PROFILE_RESTORED"}',
      });
      expect((await put(other.body.url, "{}")).status).toBe(200);
      expect(await read(cookies())).toBe("monday");

      const refused = { status: 409, body: { code: "PROFILE_RESTORED" } };
      const stale = { lastRestore: 0 };
      expect(await link(cookies(), stale)).toEqual(refused);
      expect(
        await post("/v1/objects/presign-upload-batch", {
          items: [{ key: cookies() }],
          ...stale,
        }),
      ).toEqual(refused);
      expect(
        await post("/v1/objects/delete", { key: cookies(), ...stale }),
      ).toEqual(refused);
      expect(await read(cookies())).toBe("monday");

      // The sync that begins now, and an app that knows nothing of this.
      const now = { lastRestore: await lastRestore() };
      expect(now.lastRestore).toBeGreaterThan(0);
      const fresh = await link(cookies(), now);
      expect((await put(fresh.body.url, "tuesday")).status).toBe(200);
      const names = async (restoredAt: number) =>
        put((await link(manifest)).body.url, JSON.stringify({ restoredAt }));
      expect((await names(1)).status).toBe(409);
      expect((await names(now.lastRestore)).status).toBe(200);
      expect(await server.upload(olga.token, manifest, "{}")).toBe(200);
      // Nobody makes a link pass for a newer one.
      const forged = new URL(early.body.url as string);
      forged.searchParams.set("r", String(now.lastRestore));
      expect((await put(forged, "late")).status).toBe(403);
    });

    it("leave the server with their profile", async () => {
      await snapshots("create");
      await post("/v1/objects/delete-prefix", { prefix: profileRoot });
      expect((await snapshots("list")).body).toEqual({ snapshots: [] });
    });

    it("refuse what is not a profile, a point or there", async () => {
      const point = "20261222T101500Z-abcd";
      expect(await snapshots("restore-files", { id: point })).toEqual({
        status: 404,
        body: { code: "SNAPSHOT_NOT_FOUND" },
      });
      expect((await snapshots("delete", { id: "../x" })).status).toBe(400);
      for (const root of ["profiles/", "", null, "tombstones/profiles/"]) {
        const answer = await post("/v1/objects/snapshots/create", {
          profileRoot: root,
        });
        expect(answer).toEqual({
          status: 400,
          body: { code: "SNAPSHOT_INVALID" },
        });
      }
      profileRoot = `profiles/${randomUUID()}/`;
      expect((await snapshots("create")).body).toEqual({
        code: "SNAPSHOT_NOTHING_TO_KEEP",
      });
    });

    it("cannot be wiped by a member for the whole team", async () => {
      await snapshots("create");
      const petr = server.member("Petr");
      const { status } = await post(
        "/v1/objects/delete-prefix",
        { prefix: "snapshots/profiles/" },
        petr.token,
      );
      expect(status).toBe(403);
      expect((await snapshots("list")).body.snapshots).toHaveLength(1);
    });
  });

  it("ends an event stream it cannot fill, so the app connects again", async () => {
    server.objects.listAll = async () => {
      throw new Error("EMFILE: too many open files");
    };
    const stream = await fetch(`${server.base}/v1/objects/subscribe`, {
      headers: { authorization: `Bearer ${olga.token}` },
      signal: AbortSignal.timeout(3000),
    });
    expect(stream.status).toBe(200);
    await expect(stream.text()).resolves.toBeDefined();
  });

  it("says it is not ready when its database cannot be read", async () => {
    expect((await server.call("GET", "/readyz")).status).toBe(200);
    server.store.check = () => {
      throw new Error("database disk image is malformed");
    };
    expect((await server.call("GET", "/readyz")).status).toBe(503);
  });

  it("lets a member leave, and not the owner", async () => {
    expect((await server.call("DELETE", "/v1/me", olga.token)).status).toBe(
      204,
    );
    expect((await server.call("GET", "/v1/me", olga.token)).status).toBe(401);
    expect(
      (await server.call("DELETE", "/v1/me", server.owner.token)).status,
    ).toBe(400);
  });

  it("announces a VPN or an extension as soon as it lands", async () => {
    const events = await fetch(`${server.base}/v1/objects/subscribe`, {
      headers: { authorization: `Bearer ${olga.token}` },
    });
    const reader = (events.body as ReadableStream<Uint8Array>).getReader();
    await server.upload(server.owner.token, "vpns/v1.json", "{}");
    let heard = "";
    while (!heard.includes("vpns/v1.json")) {
      const { done, value } = await reader.read();
      if (done) throw new Error("The stream ended");
      heard += Buffer.from(value).toString("utf8");
    }
    await reader.cancel();
  }, 15_000);

  it("stops at once with an app listening, after the upload in flight", async () => {
    const events = await fetch(`${server.base}/v1/objects/subscribe`, {
      headers: { authorization: `Bearer ${olga.token}` },
    });
    const { body } = await post("/v1/objects/presign-upload", { key: "a/b" });
    const status = new Promise<number | undefined>((resolve, reject) => {
      const upload = request(body.url as string, { method: "PUT" }, (answer) =>
        resolve(answer.statusCode),
      );
      upload.on("error", reject);
      upload.write("half ");
      setTimeout(() => upload.end("whole"), 300);
    });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const asked = Date.now();
    await server.stop(4_000);
    expect(Date.now() - asked).toBeLessThan(2_000);
    expect(await status).toBe(200);
    await events.text();
  });

  it("refuses to start over beside profiles it holds", async () => {
    await server.upload(olga.token, `profiles/${randomUUID()}/a`, "x");
    await server.stop();
    writeFileSync(join(server.dataDir, "owl.db"), "");
    const { WorkspaceStore } = await import(
      "./../src/workspace/workspace.store.js"
    );
    expect(() => new WorkspaceStore(server.dataDir)).toThrow("new-database");
  });
});
