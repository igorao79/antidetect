import { randomUUID } from "node:crypto";
import { type OwlServer, type Person, startOwlServer } from "./owl-server.js";
import { TEST_S3_ENDPOINT, waitForTestS3 } from "./test-env.js";

/** The same server with its objects in an S3 service. */
describe("Owl server on S3 storage", () => {
  let server: OwlServer;
  let olga: Person;

  beforeAll(async () => {
    await waitForTestS3();
    server = await startOwlServer({
      STORAGE: "s3",
      S3_ENDPOINT: TEST_S3_ENDPOINT,
      S3_ACCESS_KEY_ID: "minioadmin",
      S3_SECRET_ACCESS_KEY: "minioadmin",
      S3_BUCKET: "owl-s3-storage",
      S3_FORCE_PATH_STYLE: "true",
    });
    olga = server.member("Olga");
  }, 40_000);
  afterAll(() => server?.close());

  it("keeps a restore point and puts its files back", async () => {
    const profileRoot = `profiles/${randomUUID()}/`;
    const file = `${profileRoot}files/Default/Login Data & more`;
    const snapshots = (route: string, body: object = {}) =>
      server.call("POST", `/v1/objects/snapshots/${route}`, olga.token, {
        profileRoot,
        ...body,
      });
    await server.upload(olga.token, `${profileRoot}manifest.json`, "{}");
    await server.upload(olga.token, file, "monday");
    const { body: point } = await snapshots("create");
    expect(point).toMatchObject({ files: 1, bytes: 8 });
    await server.upload(olga.token, file, "tuesday");
    await server.upload(olga.token, `${profileRoot}files/new`, "x");
    expect((await snapshots("restore-files", { id: point.id })).body).toEqual({
      restored: 1,
      removed: 1,
    });
    const link = await server.call(
      "POST",
      "/v1/objects/presign-download",
      olga.token,
      { key: file },
    );
    expect(await (await fetch(link.body.url as string)).text()).toBe("monday");
    await server.call("POST", "/v1/objects/delete-prefix", olga.token, {
      prefix: profileRoot,
    });
    expect((await snapshots("list")).body).toEqual({ snapshots: [] });
  });

  it("announces a VPN another member shares", async () => {
    const key = `vpns/${randomUUID()}.json`;
    const events = await fetch(`${server.base}/v1/objects/subscribe`, {
      headers: { authorization: `Bearer ${olga.token}` },
    });
    const reader = (events.body as ReadableStream<Uint8Array>).getReader();
    await server.upload(server.owner.token, key, "{}");
    let heard = "";
    while (!heard.includes(key)) {
      const { done, value } = await reader.read();
      if (done) throw new Error("The stream ended");
      heard += Buffer.from(value).toString("utf8");
    }
    await reader.cancel();
  }, 15_000);
});
