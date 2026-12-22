import { readdirSync } from "node:fs";
import { request } from "node:http";
import { join } from "node:path";
import { type OwlServer, type Person, startOwlServer } from "./owl-server.js";

const MAX_LINK_SECONDS = 3600;

/** What the server accepts: field types, names, sizes, dates and how often. */
describe("Owl server: input and limits", () => {
  let server: OwlServer;
  let member: Person;

  beforeAll(async () => {
    server = await startOwlServer();
    member = server.member("Olga");
  });

  afterAll(() => server.close());

  const post = (path: string, body?: unknown) =>
    server.call("POST", path, member.token, body);

  describe("a request with a wrong field is a 400, not a server error", () => {
    it.each([
      ["stat", {}],
      ["stat", { key: 7 }],
      ["presign-upload", {}],
      ["presign-upload", { key: "profiles/../../x" }],
      ["presign-download", { key: null }],
      ["presign-upload-batch", { items: [null] }],
      ["presign-download-batch", { keys: [7] }],
      ["delete", {}],
      ["delete-prefix", {}],
      ["delete-prefix", { prefix: ["profiles/"] }],
      ["list", { prefix: 7 }],
      ["list", { prefix: "profiles/", maxKeys: -1 }],
      ["list", { prefix: "profiles/", continuationToken: 7 }],
    ])("%s %j", async (route, body) => {
      expect((await post(`/v1/objects/${route}`, body)).status).toBe(400);
    });

    it("also without a body", async () => {
      expect((await post("/v1/objects/stat")).status).toBe(400);
    });
  });

  it("deletes nothing when the owner's request names no prefix", async () => {
    const key = "proxies/kept.json";
    await server.upload(member.token, key, "{}");
    const { status } = await server.call(
      "POST",
      "/v1/objects/delete-prefix",
      server.owner.token,
      {},
    );
    expect({ status, kept: await server.exists(key) }).toEqual({
      status: 400,
      kept: true,
    });
  });

  it("never signs a link for longer than an hour", async () => {
    for (const expiresIn of [86_400, 1e12, -5, "week"]) {
      const { body } = await post("/v1/objects/presign-download", {
        key: "profiles/p1/files/a",
        expiresIn,
      });
      const exp = Number(new URL(body.url as string).searchParams.get("exp"));
      const left = exp - Date.now() / 1000;
      expect(left).toBeGreaterThan(0);
      expect(left).toBeLessThanOrEqual(MAX_LINK_SECONDS);
    }
  });

  // The newest `updated_at` wins everywhere, so a date from the future would
  // keep every later edit of the object from ever being taken.
  it("refuses an edit date from the future", async () => {
    const nextYear = Math.floor(Date.now() / 1000) + 365 * 86_400;
    const { status } = await post("/v1/objects/presign-upload", {
      key: "proxies/x1.json",
      metadata: { "updated-at": String(nextYear) },
    });
    expect(status).toBe(400);
  });

  it("keeps the edit date the link was signed for", async () => {
    const key = "proxies/x2.json";
    const { body } = await post("/v1/objects/presign-upload", {
      key,
      metadata: { "updated-at": "1700000000" },
    });
    await fetch(body.url as string, {
      method: "PUT",
      headers: { "x-amz-meta-updated-at": "1999999999" },
      body: "{}",
    });
    const stat = await post("/v1/objects/stat", { key });
    expect(
      (stat.body.metadata as Record<string, string> | undefined)?.[
        "updated-at"
      ],
    ).not.toBe("1999999999");
  });

  it("takes a lock only for something that can be a profile id", async () => {
    for (const id of ["x".repeat(2000), "a%20b", "%00"]) {
      expect((await post(`/v1/profile-locks/${id}`, {})).status).toBe(400);
    }
  });

  it("stores names without control characters", async () => {
    const { code } = server.store.createInvite("member", null);
    const { body } = await server.call("POST", "/v1/join", undefined, {
      code,
      name: "Ol\u0000ga\n\u001b[31m",
    });
    expect((body.member as { name: string }).name).not.toMatch(/\p{Cc}/u);
  });

  it("does not read a large body from someone without a token", async () => {
    const { status } = await server.call("POST", "/v1/join", undefined, {
      code: "x",
      name: "x",
      padding: "x".repeat(2 * 1024 * 1024),
    });
    expect(status).toBe(413);
  });

  it("takes the largest batch the app sends", async () => {
    const items = Array.from({ length: 500 }, (_, i) => ({
      key: `profiles/p1/files/${"d".repeat(200)}/${"n".repeat(200)}${i}`,
    }));
    const { status, body } = await post("/v1/objects/presign-upload-batch", {
      items,
    });
    expect(status).toBe(200);
    expect(body.items).toHaveLength(500);
  });

  it("serves a stored file as a download, whatever type it claims", async () => {
    const key = "profiles/p1/files/page.html";
    const up = await post("/v1/objects/presign-upload", { key });
    await fetch(up.body.url as string, {
      method: "PUT",
      headers: { "content-type": "text/html" },
      body: "<p>hello</p>",
    });
    const down = await post("/v1/objects/presign-download", { key });
    const { headers } = await fetch(down.body.url as string);
    expect(headers.get("x-content-type-options")).toBe("nosniff");
    expect(headers.get("content-disposition")).toMatch(/^attachment/);
  });

  it("leaves nothing behind when an upload is cut off", async () => {
    const { body } = await post("/v1/objects/presign-upload", {
      key: "profiles/p1/files/big",
    });
    await new Promise<void>((resolve) => {
      const put = request(body.url as string, {
        method: "PUT",
        headers: { "content-length": 1_000_000 },
      });
      put.on("error", () => resolve());
      put.on("close", () => resolve());
      put.write(Buffer.alloc(200_000), () =>
        setTimeout(() => put.destroy(), 200),
      );
    });
    const leftovers = () => readdirSync(join(server.dataDir, "tmp"));
    for (let i = 0; i < 20 && leftovers().length > 0; i++) {
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    expect(leftovers()).toEqual([]);
  });
});

describe("Owl server: how often one address may try to join", () => {
  let server: OwlServer;

  beforeEach(async () => {
    server = await startOwlServer();
  });

  afterEach(() => server.close());

  const attempt = (address: string, code = "made-up") =>
    server.call(
      "POST",
      "/v1/join",
      undefined,
      { code, name: "Olga" },
      { "x-forwarded-for": address },
    );

  it("stops an address after ten attempts in a minute", async () => {
    const seen: number[] = [];
    for (let i = 0; i < 11; i++) {
      seen.push((await attempt("203.0.113.5")).status);
    }
    expect(seen).toEqual([...Array(10).fill(401), 429]);
  });

  // Behind Caddy or nginx, as the installer sets the server up, every request
  // comes from the proxy's address.
  it("counts people behind the HTTPS proxy separately", async () => {
    for (let i = 0; i < 10; i++) await attempt("203.0.113.5");
    const { code } = server.store.createInvite("member", null);
    expect((await attempt("198.51.100.7", code)).status).toBe(200);
  });
});
