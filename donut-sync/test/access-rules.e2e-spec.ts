import { randomUUID } from "node:crypto";
import { INVITE_TTL_MS } from "./../src/workspace/workspace.store.js";
import { type OwlServer, type Person, startOwlServer } from "./owl-server.js";

const SYNC_TOKEN = "e2e-only-shared-token-000000";

/** The documented rules about shared profiles, removed members, API keys and
 * invites, on a server the way `docker compose up` runs it. */
describe("Owl server: the rules of sharing", () => {
  let server: OwlServer;
  let olga: Person;
  let petr: Person;

  beforeAll(async () => {
    server = await startOwlServer({ SYNC_TOKEN });
    olga = server.member("Olga");
    petr = server.member("Petr");
  });

  afterAll(() => server.close());

  const post = (path: string, who: Person | string, body: unknown = {}) =>
    server.call("POST", path, typeof who === "string" ? who : who.token, body);

  /** A profile somebody shares; its id. */
  const share = async (token: string) => {
    const id = randomUUID();
    for (const [name, body] of [
      ["metadata.json", "{}"],
      ["manifest.json", "{}"],
      ["files/cookies.sqlite", "cookies"],
    ]) {
      expect(await server.upload(token, `profiles/${id}/${name}`, body)).toBe(
        200,
      );
    }
    return id;
  };
  const metadata = (id: string) => `profiles/${id}/metadata.json`;
  const tombstone = (id: string) => `tombstones/profiles/${id}.json`;

  describe("taking a profile off the server", () => {
    // README: "Снять его с общего доступа может тот, кто поделился, или
    // владелец сервера."
    it.each([
      ["the whole folder", () => "profiles/"],
      ["part of the folder's name", () => "prof"],
      ["the profile without its slash", (id: string) => `profiles/${id}`],
      ["the start of its id", (id: string) => `profiles/${id.slice(0, 8)}`],
    ])("refuses a member who names %s", async (_, prefixOf) => {
      const id = await share(olga.token);
      const { status } = await post("/v1/objects/delete-prefix", petr, {
        prefix: prefixOf(id),
      });
      expect({ status, kept: await server.exists(metadata(id)) }).toEqual({
        status: 403,
        kept: true,
      });
    });

    it("refuses a member who deletes the profile's own record", async () => {
      const id = await share(olga.token);
      const { status } = await post("/v1/objects/delete", petr, {
        key: metadata(id),
      });
      expect({ status, kept: await server.exists(metadata(id)) }).toEqual({
        status: 403,
        kept: true,
      });
    });

    // The mark makes every member's app erase its copy of the profile, so it
    // follows the same rule as the delete.
    it("refuses a deletion mark for someone else's profile on a file delete", async () => {
      const id = await share(olga.token);
      await post("/v1/objects/delete", petr, {
        key: `profiles/${id}/files/none`,
        tombstoneKey: tombstone(id),
      });
      expect(await server.exists(tombstone(id))).toBe(false);
    });

    it("refuses a deletion mark for someone else's profile as an upload", async () => {
      const id = await share(olga.token);
      await server.upload(petr.token, tombstone(id), "{}");
      expect(await server.exists(tombstone(id))).toBe(false);
    });

    it("refuses a deletion mark for another profile when removing one's own", async () => {
      const id = await share(olga.token);
      const own = await share(petr.token);
      await post("/v1/objects/delete-prefix", petr, {
        prefix: `profiles/${own}/`,
        tombstoneKey: tombstone(id),
      });
      expect(await server.exists(tombstone(id))).toBe(false);
    });

    it("never writes a deletion mark over a profile's files", async () => {
      const id = await share(olga.token);
      const own = await share(petr.token);
      await post("/v1/objects/delete-prefix", petr, {
        prefix: `profiles/${own}/`,
        tombstoneKey: metadata(id),
      });
      const link = await post("/v1/objects/presign-download", olga, {
        key: metadata(id),
      });
      expect(await (await fetch(link.body.url as string)).text()).toBe("{}");
    });

    it("refuses a member when the server's own token shared the profile", async () => {
      const id = await share(SYNC_TOKEN);
      const { status } = await post("/v1/objects/delete-prefix", petr, {
        prefix: `profiles/${id}/`,
      });
      expect(status).toBe(403);
    });

    it("makes whoever shares it next its sharer", async () => {
      const id = await share(olga.token);
      await post("/v1/objects/delete-prefix", olga, {
        prefix: `profiles/${id}/`,
      });
      await server.upload(petr.token, metadata(id), "{}");
      const byFormer = await post("/v1/objects/delete-prefix", olga, {
        prefix: `profiles/${id}/`,
      });
      const bySharer = await post("/v1/objects/delete-prefix", petr, {
        prefix: `profiles/${id}/`,
      });
      expect([byFormer.status, bySharer.status]).toEqual([403, 200]);
    });

    it("still lets the sharer and the owner do it, mark included", async () => {
      for (const who of [olga, server.owner]) {
        const id = await share(olga.token);
        const { body } = await post("/v1/objects/delete-prefix", who, {
          prefix: `profiles/${id}/`,
          tombstoneKey: tombstone(id),
        });
        expect(body).toEqual({ deletedCount: 3, tombstoneCreated: true });
        expect(await server.exists(tombstone(id))).toBe(true);
      }
    });

    it("marks it deleted before a file goes, also on a full disk", async () => {
      const id = await share(olga.token);
      const told: string[] = [];
      const watching = server.objects.changes.subscribe(({ type, key }) =>
        told.push(`${type} ${key}`),
      );
      const { hasRoom } = server.objects;
      server.objects.hasRoom = async () => false;
      try {
        const answer = await post("/v1/objects/delete-prefix", olga, {
          prefix: `profiles/${id}/`,
          tombstoneKey: tombstone(id),
        });
        expect(answer.body).toEqual({
          deletedCount: 3,
          tombstoneCreated: true,
        });
      } finally {
        server.objects.hasRoom = hasRoom;
        watching.unsubscribe();
      }
      expect(told[0]).toBe(`change ${tombstone(id)}`);
      expect(told).toHaveLength(4);
    });

    it("can be finished when it broke off", async () => {
      const id = await share(olga.token);
      const root = { profileRoot: `profiles/${id}/` };
      await post("/v1/objects/snapshots/create", olga, root);
      const remove = () =>
        post("/v1/objects/delete-prefix", olga, {
          prefix: root.profileRoot,
          tombstoneKey: tombstone(id),
        });
      server.objects.delete = async () => {
        throw new Error("The disk is away");
      };
      try {
        expect((await remove()).status).toBe(500);
      } finally {
        // Back to the class's own.
        Reflect.deleteProperty(server.objects, "delete");
      }
      // Whoever looks now sees a deleted profile, not one to upload again.
      expect(await server.exists(tombstone(id))).toBe(true);
      expect(await remove()).toMatchObject({
        status: 200,
        body: { deletedCount: 3 },
      });
      expect(await server.objects.listAll(`snapshots/profiles/${id}/`)).toEqual(
        [],
      );
    });

    it("lets a member share a copy of one that left the server long ago", async () => {
      // Servers before this one never forgot who had shared a profile.
      const id = randomUUID();
      server.store.recordProfileOwner(id, petr.id);
      const cleared = await post("/v1/objects/delete", olga, {
        key: tombstone(id),
      });
      expect(cleared.status).toBe(200);
      for (const name of ["metadata.json", "manifest.json"]) {
        await server.upload(olga.token, `profiles/${id}/${name}`, "{}");
      }
      expect(server.store.profileOwner(id)).toBe(olga.id);
    });

    it("still lets a member work in it: write, and delete a file inside", async () => {
      const id = await share(olga.token);
      const file = `profiles/${id}/files/cookies.sqlite`;
      expect(await server.upload(petr.token, file, "newer")).toBe(200);
      const { body } = await post("/v1/objects/delete", petr, { key: file });
      expect(body).toEqual({ deleted: true, tombstoneCreated: false });
    });

    it("still lets a member delete a proxy with its own mark", async () => {
      await server.upload(petr.token, "proxies/x1.json", "{}");
      const { body } = await post("/v1/objects/delete", petr, {
        key: "proxies/x1.json",
        tombstoneKey: "tombstones/proxies/x1.json",
      });
      expect(body).toEqual({ deleted: true, tombstoneCreated: true });
    });
  });

  describe("restore points of a shared profile", () => {
    let id: string;
    let root: { profileRoot: string };
    let point: { id: string };
    const snapshots = (
      route: string,
      who: Person | string,
      body: object = {},
    ) => post(`/v1/objects/snapshots/${route}`, who, { ...root, ...body });
    const restore = (who: Person, body: object = {}) =>
      snapshots("restore-files", who, { ...point, ...body });
    /** Take the profile's lease; the token of it. */
    const lease = async (who: Person, deviceId = "d1", deviceName = "Mac") =>
      (await post("/v1/locks/acquire", who, { ...root, deviceId, deviceName }))
        .body.token as string;

    beforeEach(async () => {
      id = await share(olga.token);
      root = { profileRoot: `profiles/${id}/` };
      const { body } = await snapshots("create", olga);
      point = { id: body.id as string };
    });

    it("are made and restored by any member", async () => {
      const made = await snapshots("create", petr, {
        kind: "before",
        keep: point.id,
      });
      // The version there is has it all already.
      expect(made).toMatchObject({ status: 200, body: point });
      expect(await restore(petr)).toMatchObject({
        status: 200,
        body: { restored: 1, published: true },
      });
    });

    it("are deleted by who shared the profile or the owner", async () => {
      expect((await snapshots("delete", petr, point)).status).toBe(403);
      expect((await snapshots("list", olga)).body.snapshots).toHaveLength(1);
      expect((await snapshots("delete", olga, point)).status).toBe(200);
      const { body } = await snapshots("create", petr);
      expect(
        (await snapshots("delete", server.owner, { id: body.id })).status,
      ).toBe(200);
      expect((await snapshots("list", olga)).body.snapshots).toEqual([]);
    });

    it("never push out those of another member", async () => {
      for (let n = 0; n < 6; n++) await snapshots("create", petr);
      const { body } = await snapshots("list", petr);
      const ids = (body.snapshots as Array<{ id: string }>).map((p) => p.id);
      expect(ids).toHaveLength(4);
      expect(ids).toContain(point.id);
    });

    it("take a password off only for who shared the profile or the owner", async () => {
      const file = (path: string) => ({ path, size: 1, hash: "-" });
      const manifest = `${root.profileRoot}manifest.json`;
      const publish = (...paths: string[]) =>
        server.upload(
          olga.token,
          manifest,
          JSON.stringify({ files: paths.map(file) }),
        );
      await publish("cookies.sqlite");
      point = { id: (await snapshots("create", olga)).body.id as string };
      const seal = () => publish("cookies.sqlite", "profile/.donut-pw-verify");
      await seal();
      expect(await restore(petr)).toEqual({
        status: 403,
        body: { code: "SNAPSHOT_TAKES_PASSWORD_OFF" },
      });
      expect((await restore(olga)).status).toBe(200);
      await seal();
      expect((await restore(server.owner)).status).toBe(200);
    });

    it("bring an earlier password back only for the same two", async () => {
      const sealWith = async (salt: string) => {
        await server.upload(
          olga.token,
          `${root.profileRoot}files/.donut-pw-salt`,
          JSON.stringify({ salt }),
        );
        const files = [
          { path: "profile/.donut-pw-verify", size: 1, hash: "-" },
        ];
        await server.upload(
          olga.token,
          `${root.profileRoot}manifest.json`,
          JSON.stringify({ files }),
        );
      };
      await sealWith("first");
      point = { id: (await snapshots("create", olga)).body.id as string };
      expect((await restore(petr)).status).toBe(200);
      await sealWith("second");
      expect(await restore(petr)).toEqual({
        status: 403,
        body: { code: "SNAPSHOT_TAKES_PASSWORD_OFF" },
      });
      expect((await restore(olga)).status).toBe(200);
      await sealWith("second");
      expect((await restore(server.owner)).status).toBe(200);
    });

    it("cannot be changed or emptied from outside", async () => {
      const file = `snapshots/${root.profileRoot}${point.id}/files/cookies.sqlite`;
      expect(await server.upload(petr.token, file, "other")).toBe(403);
      expect(
        (await post("/v1/objects/delete", petr, { key: file })).status,
      ).toBe(403);
      const batch = await post("/v1/objects/presign-upload-batch", petr, {
        items: [{ key: file }],
      });
      expect(batch.status).toBe(403);
      expect((await restore(petr)).body.restored).toBe(1);
    });

    it("are not restored while another member has the profile open", async () => {
      await post(`/v1/profile-locks/${id}`, olga);
      expect(await restore(petr)).toEqual({
        status: 409,
        body: {
          code: "PROFILE_LOCKED_BY_MEMBER",
          lockedBy: olga.id,
          lockedByEmail: "Olga",
        },
      });
      // Its holder may.
      expect((await restore(olga)).status).toBe(200);
      await server.call("DELETE", `/v1/profile-locks/${id}`, olga.token);
      expect((await restore(petr)).status).toBe(200);
    });

    it("are not restored while another device holds the lease", async () => {
      const token = await lease(olga);
      expect(await restore(petr)).toMatchObject({
        status: 409,
        body: {
          code: "PROFILE_LEASE_HELD",
          holder: { deviceId: "d1", deviceName: "Mac" },
          sameAccount: false,
        },
      });
      expect(await restore(olga, { leaseToken: "wrong" })).toMatchObject({
        status: 409,
        body: { code: "PROFILE_LEASE_HELD", sameAccount: true },
      });
      expect((await restore(olga, { leaseToken: token })).status).toBe(200);
    });
  });

  describe("a removed member", () => {
    // README: "доступ пропадает сразу, блокировки этого участника снимаются".
    const remove = async (person: Person) =>
      expect(
        (
          await server.call(
            "DELETE",
            `/v1/members/${person.id}`,
            server.owner.token,
          )
        ).status,
      ).toBe(204);

    it("loses the token, the locks and the leases", async () => {
      const gone = server.member("Gone");
      const id = randomUUID();
      const lease = { profileRoot: `profiles/${id}/`, deviceId: "d1" };
      await post(`/v1/profile-locks/${id}`, gone);
      await post("/v1/locks/acquire", gone, lease);
      await remove(gone);
      expect((await post("/v1/objects/list", gone)).status).toBe(401);
      expect((await post(`/v1/profile-locks/${id}`, olga)).body).toEqual({
        success: true,
      });
      expect((await post("/v1/locks/acquire", olga, lease)).status).toBe(200);
    });

    it("cannot download by a link received before", async () => {
      const gone = server.member("Gone");
      const id = await share(olga.token);
      const link = await post("/v1/objects/presign-download", gone, {
        key: `profiles/${id}/files/cookies.sqlite`,
      });
      await remove(gone);
      expect((await fetch(link.body.url as string)).status).toBe(403);
    });

    it("cannot upload by a link received before", async () => {
      const gone = server.member("Gone");
      const id = await share(olga.token);
      const link = await post("/v1/objects/presign-upload", gone, {
        key: `profiles/${id}/files/cookies.sqlite`,
      });
      await remove(gone);
      const put = await fetch(link.body.url as string, {
        method: "PUT",
        body: "late",
      });
      expect(put.status).toBe(403);
    });

    it("hears nothing more on an open event stream", async () => {
      const gone = server.member("Gone");
      const stop = new AbortController();
      const stream = await fetch(`${server.base}/v1/objects/subscribe`, {
        headers: { authorization: `Bearer ${gone.token}` },
        signal: stop.signal,
      });
      let heard = "";
      const reading = (async () => {
        const decoder = new TextDecoder();
        for await (const chunk of stream.body as unknown as AsyncIterable<Uint8Array>) {
          heard += decoder.decode(chunk, { stream: true });
        }
      })().catch(() => undefined);
      const before = randomUUID();
      const after = randomUUID();
      await post(`/v1/profile-locks/${before}`, olga);
      await new Promise((resolve) => setTimeout(resolve, 300));
      await remove(gone);
      await post(`/v1/profile-locks/${after}`, olga);
      await new Promise((resolve) => setTimeout(resolve, 700));
      stop.abort();
      await reading;
      expect({
        before: heard.includes(before),
        after: heard.includes(after),
      }).toEqual({ before: true, after: false });
    });
  });

  describe("API keys", () => {
    it("take the invites they made with them when revoked", async () => {
      const key = server.store.createApiKey("CRM", server.owner.id);
      const invite = await post("/v1/invites", key.key);
      expect(invite.status).toBe(200);
      await server.call("DELETE", `/v1/api-keys/${key.id}`, server.owner.token);
      expect((await server.call("GET", "/v1/members", key.key)).status).toBe(
        401,
      );
      const joined = await server.call("POST", "/v1/join", undefined, {
        code: invite.body.code,
        name: "Late",
      });
      expect(joined.status).toBe(401);
    });
  });

  describe("invites", () => {
    it("admit one person, however many try at once", async () => {
      const invite = await post("/v1/invites", server.owner);
      const joins = await Promise.all(
        ["A", "B", "C"].map((name) =>
          server.call("POST", "/v1/join", undefined, {
            code: invite.body.code,
            name,
          }),
        ),
      );
      expect(joins.map((j) => j.status).sort()).toEqual([200, 401, 401]);
    });

    it("stop working when revoked", async () => {
      const invite = await post("/v1/invites", server.owner);
      await server.call(
        "DELETE",
        `/v1/invites/${invite.body.id}`,
        server.owner.token,
      );
      const joined = await server.call("POST", "/v1/join", undefined, {
        code: invite.body.code,
        name: "Late",
      });
      expect(joined.status).toBe(401);
    });

    it("stop working after seven days", () => {
      const { code } = server.store.createInvite("member", null);
      const { code: inTime } = server.store.createInvite("member", null);
      const now = Date.now();
      jest.useFakeTimers({ now: now + INVITE_TTL_MS - 60_000 });
      const early = server.store.join(inTime, "In time");
      jest.setSystemTime(now + INVITE_TTL_MS + 60_000);
      const late = server.store.join(code, "Late");
      jest.useRealTimers();
      expect([early === null, late === null]).toEqual([false, true]);
    });

    it("never make a second owner", () => {
      const { code } = server.store.createInvite("owner", null);
      expect(server.store.join(code, "Eve")).toBeNull();
    });
  });
});
