import { type OwlServer, type Person, startOwlServer } from "./owl-server.js";

interface Line {
  id: number;
  actor: { userId: string; email: string; kind: string };
  action: string;
  target: { type: string; id: string; name: string | null };
  detail: Record<string, unknown> | null;
  source: string;
}

describe("Owl server: the journal", () => {
  let server: OwlServer;
  let anna: Person;

  beforeAll(async () => {
    server = await startOwlServer();
    anna = server.member("Anna");
  });

  afterAll(() => server.close());

  const read = async (query = ""): Promise<Line[]> => {
    const { status, body } = await server.call(
      "GET",
      `/v1/activity${query}`,
      server.owner.token,
    );
    expect(status).toBe(200);
    return body.items as Line[];
  };
  /** The lines about one item, oldest first: who, what and the detail. */
  const about = async (id: string) =>
    (await read())
      .filter(({ target }) => target.id === id)
      .reverse()
      .map(({ actor, action, detail }) =>
        detail ? [actor.email, action, detail] : [actor.email, action],
      );
  const share = async (person: Person, id: string, name: string) => {
    await server.upload(person.token, `profiles/${id}/files/a`, "a");
    await server.upload(
      person.token,
      `profiles/${id}/metadata.json`,
      JSON.stringify({ id, name }),
    );
  };
  const report = (person: Person, events: unknown) =>
    server.call("POST", "/v1/activity", person.token, { events });

  it("follows a shared profile from its first upload to its removal", async () => {
    await share(anna, "p1", "Shop 1");
    await server.upload(anna.token, "profiles/p1/files/b", "b");
    const lock = "/v1/profile-locks/p1";
    await server.call("POST", lock, anna.token);
    await server.call("POST", `${lock}/heartbeat`, anna.token);
    await server.call("DELETE", lock, anna.token);
    // Closed and opened again at once: the same session goes on.
    await server.call("POST", lock, anna.token);
    await server.call("DELETE", `${lock}?force=1`, server.owner.token);
    await server.call("POST", lock, anna.token);
    await server.call("DELETE", `${lock}?started=0`, anna.token);
    const removal = {
      prefix: "profiles/p1/",
      tombstoneKey: "tombstones/profiles/p1.json",
    };
    const gone = "/v1/objects/delete-prefix";
    await server.call("POST", gone, anna.token, removal);
    // The app asks again when it did not hear the answer.
    await server.call("POST", gone, anna.token, removal);

    expect(await about("p1")).toEqual([
      ["Anna", "profile.share"],
      ["Anna", "profile.launch"],
      ["Ivan", "profile.unlock", { holder: "Anna", seconds: 0 }],
      ["Anna", "profile.launch_failed"],
      ["Anna", "profile.unshare"],
    ]);
    const names = (await read()).filter(({ target }) => target.id === "p1");
    expect(new Set(names.map(({ target }) => target.name))).toEqual(
      new Set(["Shop 1"]),
    );

    await report(anna, [
      { action: "profile.delete", targetType: "profile", targetId: "p1" },
    ]);
    expect((await about("p1")).at(-1)).toEqual(["Anna", "profile.delete"]);
  });

  it("locks a profile it does not have without a word in the journal", async () => {
    const lock = "/v1/profile-locks/made-up";
    const taken = await server.call("POST", lock, anna.token);
    expect(taken.body).toEqual({ success: true });
    expect((await server.call("DELETE", lock, anna.token)).status).toBe(204);
    expect(await about("made-up")).toEqual([]);
  });

  it("notes what is done with restore points", async () => {
    await share(anna, "p2", "Shop 2");
    await server.upload(anna.token, "profiles/p2/manifest.json", "{}");
    const points = "/v1/objects/snapshots";
    const root = { profileRoot: "profiles/p2/" };
    await server.call("POST", `${points}/create`, anna.token, {
      ...root,
      kind: "manual",
    });
    const { body } = await server.call(
      "POST",
      `${points}/list`,
      anna.token,
      root,
    );
    const [{ id }] = body.snapshots as Array<{ id: string }>;
    const point = { ...root, id };
    const lock = "/v1/profile-locks/p2";
    await server.call("POST", `${lock}?for=restore`, anna.token);
    await server.call("POST", `${points}/restore-files`, anna.token, point);
    await server.call("DELETE", lock, anna.token);
    // Refused, or given up before it began: no event either.
    await server.call("POST", `${lock}?for=restore`, anna.token);
    await server.call("DELETE", lock, anna.token);
    await server.call("POST", `${points}/delete`, anna.token, point);
    // One that is not there changes nothing, so it is no event.
    await server.call("POST", `${points}/restore-files`, anna.token, point);
    expect((await about("p2")).slice(1)).toEqual([
      ["Anna", "profile.point_restore", { point: id }],
      ["Anna", "profile.point_delete", { point: id }],
    ]);
  });

  it("notes who joins, leaves and is removed, invites and keys", async () => {
    const { token } = server.owner;
    const invite = await server.call("POST", "/v1/invites", token, {});
    const late = await server.call("POST", "/v1/invites", token, {});
    await server.call("DELETE", `/v1/invites/${late.body.id}`, token);
    const joined = await server.call("POST", "/v1/join", undefined, {
      code: invite.body.code,
      name: "Olga",
    });
    const olga = (joined.body.member as { id: string }).id;
    await server.call("DELETE", `/v1/members/${olga}`, token);
    const petr = server.member("Petr");
    await server.call("DELETE", "/v1/me", petr.token);
    const key = await server.call("POST", "/v1/api-keys", token, {
      name: "Report",
      scope: "read",
    });
    await server.call("DELETE", `/v1/api-keys/${key.body.id}`, token);

    expect(await about(invite.body.id as string)).toEqual([
      ["Ivan", "member.invite"],
    ]);
    expect(await about(late.body.id as string)).toEqual([
      ["Ivan", "member.invite"],
      ["Ivan", "invitation.cancel"],
    ]);
    expect(await about(olga)).toEqual([
      ["Olga", "member.join"],
      ["Ivan", "member.remove"],
    ]);
    expect(await about(petr.id)).toEqual([["Petr", "member.leave"]]);
    expect(await about(key.body.id as string)).toEqual([
      ["Ivan", "api_key.create", { scope: "read" }],
      ["Ivan", "api_key.revoke"],
    ]);
    // Neither the invite code nor the key itself.
    const journal = JSON.stringify(await read("?limit=200"));
    expect(journal).not.toContain(invite.body.code);
    expect(journal).not.toContain(key.body.key);
  });

  it("takes what a member's app reports, under that member's name only", async () => {
    const { status, body } = await report(anna, [
      {
        action: "proxy.update",
        targetType: "proxy",
        targetId: "x1",
        targetName: "Germany",
        actor: { userId: server.owner.id },
        detail: { fields: ["note"], note: "secret" },
      },
      { action: "proxy.unknown", targetType: "proxy", targetId: "x1" },
    ]);
    expect([status, body]).toEqual([200, { accepted: 1 }]);
    const [line] = await read("?targetType=proxy");
    expect(line).toMatchObject({
      actor: { userId: anna.id, email: "Anna", kind: "member" },
      detail: { fields: ["note"] },
      source: "client",
    });
    expect((await report(anna, new Array(51).fill({}))).status).toBe(400);
    expect((await report(anna, "all of it")).status).toBe(400);
  });

  it("narrows and pages what the owner reads", async () => {
    const mine = await read(`?actor=${anna.id}&limit=200`);
    expect(mine.every(({ actor }) => actor.userId === anna.id)).toBe(true);
    const opened = await read("?action=profile.launch");
    expect(opened.map(({ target }) => target.id)).toEqual(["p1"]);
    expect(await read("?since=2999-01-01")).toEqual([]);

    const paged: number[] = [];
    let cursor: string | null = "";
    while (cursor !== null) {
      const { body } = await server.call(
        "GET",
        `/v1/activity?limit=3&cursor=${cursor}`,
        server.owner.token,
      );
      paged.push(...(body.items as Line[]).map(({ id }) => id));
      cursor = body.nextCursor as string | null;
    }
    expect(paged).toEqual((await read("?limit=200")).map(({ id }) => id));
    const bad = await server.call(
      "GET",
      "/v1/activity?targetType=planet",
      server.owner.token,
    );
    expect(bad.status).toBe(400);
  });

  it("is read by the owner and full keys, not by members or read keys", async () => {
    const { store, owner } = server;
    const full = store.createApiKey("CRM", owner.id).key;
    const limited = store.createApiKey("Report", owner.id, "read").key;
    const statusFor = async (token: string) =>
      (await server.call("GET", "/v1/activity", token)).status;
    expect(await statusFor(full)).toBe(200);
    expect(await statusFor(limited)).toBe(403);
    expect(await statusFor(anna.token)).toBe(403);
  });

  it("makes keys that only read when asked, and full ones for older apps", async () => {
    const make = (body: object) =>
      server.call("POST", "/v1/api-keys", server.owner.token, body);
    expect((await make({ name: "Old app" })).body.scope).toBe("full");
    expect((await make({ name: "x", scope: "write" })).status).toBe(400);
    const made = await make({ name: "Report", scope: "read" });
    expect(made.body.scope).toBe("read");
    const listed = await server.call("GET", "/v1/api-keys", server.owner.token);
    expect(listed.body.keys).toContainEqual(
      expect.objectContaining({ id: made.body.id, scope: "read" }),
    );
    const key = made.body.key as string;
    expect((await server.call("GET", "/v1/profiles", key)).status).toBe(200);
    expect((await server.call("POST", "/v1/invites", key, {})).status).toBe(
      403,
    );
  });
});
