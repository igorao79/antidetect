import { type OwlServer, type Person, startOwlServer } from "./owl-server.js";

/**
 * Every route against everyone who may call it: no token, a member, a
 * read-only API key, a full one and the owner. The numbers are the documented
 * rules (README, "API для скриптов" and "Как пригласить человека"). `ok` is any
 * answer that is neither 401 nor 403: the caller was let through.
 */
type Expected = 401 | 403 | "ok";
type Row = [
  method: string,
  path: string,
  body: unknown,
  nobody: Expected,
  member: Expected,
  readKey: Expected,
  apiKey: Expected,
  owner: Expected,
];

const KEY = { key: "profiles/none/files/a" };
const PROFILE = { profileRoot: "profiles/none/" };
const POINT = { ...PROFILE, id: "20261222T101500Z-abcd" };
const LEASE = { profileRoot: "profiles/none/", deviceId: "d1" };

const ROWS: Row[] = [
  // Who belongs here
  ["GET", "/v1/me", undefined, 401, "ok", "ok", "ok", "ok"],
  ["DELETE", "/v1/me", undefined, 401, "ok", 403, "ok", "ok"],
  ["GET", "/v1/members", undefined, 401, "ok", "ok", "ok", "ok"],
  ["DELETE", "/v1/members/none", undefined, 401, 403, 403, "ok", "ok"],
  ["POST", "/v1/invites", {}, 401, 403, 403, "ok", "ok"],
  ["GET", "/v1/invites", undefined, 401, 403, 403, "ok", "ok"],
  ["DELETE", "/v1/invites/none", undefined, 401, 403, 403, "ok", "ok"],
  ["GET", "/v1/profiles", undefined, 401, "ok", "ok", "ok", "ok"],
  // Keys are made by the owner in person
  ["GET", "/v1/api-keys", undefined, 401, 403, 403, 403, "ok"],
  ["POST", "/v1/api-keys", { name: "x" }, 401, 403, 403, 403, "ok"],
  ["DELETE", "/v1/api-keys/none", undefined, 401, 403, 403, 403, "ok"],
  // The journal: people add to it, the owner and full keys read it
  ["GET", "/v1/activity", undefined, 401, 403, 403, "ok", "ok"],
  ["POST", "/v1/activity", { events: [] }, 401, "ok", 403, 403, "ok"],
  // Locks: a key reads them, only people take them
  ["GET", "/v1/profile-locks", undefined, 401, "ok", "ok", "ok", "ok"],
  ["POST", "/v1/profile-locks/none", {}, 401, "ok", 403, 403, "ok"],
  ["POST", "/v1/profile-locks/none/heartbeat", {}, 401, "ok", 403, 403, "ok"],
  ["DELETE", "/v1/profile-locks/gone", undefined, 401, "ok", 403, 403, "ok"],
  [
    "DELETE",
    "/v1/profile-locks/gone?force=1",
    undefined,
    401,
    "ok",
    403,
    403,
    "ok",
  ],
  ["POST", "/v1/locks/acquire", LEASE, 401, "ok", 403, 403, "ok"],
  [
    "POST",
    "/v1/locks/renew",
    { ...LEASE, token: "t" },
    401,
    "ok",
    403,
    403,
    "ok",
  ],
  [
    "POST",
    "/v1/locks/release",
    { ...LEASE, token: "t" },
    401,
    "ok",
    403,
    403,
    "ok",
  ],
  ["POST", "/v1/locks/status", LEASE, 401, "ok", 403, 403, "ok"],
  // Synced data: people only
  ["POST", "/v1/objects/stat", KEY, 401, "ok", 403, 403, "ok"],
  [
    "POST",
    "/v1/objects/list",
    { prefix: "profiles/" },
    401,
    "ok",
    403,
    403,
    "ok",
  ],
  ["POST", "/v1/objects/presign-download", KEY, 401, "ok", 403, 403, "ok"],
  ["POST", "/v1/objects/presign-upload", KEY, 401, "ok", 403, 403, "ok"],
  [
    "POST",
    "/v1/objects/presign-download-batch",
    { keys: [KEY.key] },
    401,
    "ok",
    403,
    403,
    "ok",
  ],
  [
    "POST",
    "/v1/objects/presign-upload-batch",
    { items: [KEY] },
    401,
    "ok",
    403,
    403,
    "ok",
  ],
  ["POST", "/v1/objects/delete", KEY, 401, "ok", 403, 403, "ok"],
  [
    "POST",
    "/v1/objects/delete-prefix",
    { prefix: "" },
    401,
    403,
    403,
    403,
    "ok",
  ],
  // Restore points hold the same data
  ["POST", "/v1/objects/snapshots/list", PROFILE, 401, "ok", 403, 403, "ok"],
  ["POST", "/v1/objects/snapshots/create", PROFILE, 401, "ok", 403, 403, "ok"],
  ["POST", "/v1/objects/snapshots/delete", POINT, 401, "ok", 403, 403, "ok"],
  [
    "POST",
    "/v1/objects/snapshots/restore-files",
    POINT,
    401,
    "ok",
    403,
    403,
    "ok",
  ],
  // Transfers go by a signed link, never by a token
  ["GET", "/v1/blob/profiles/none/files/a", undefined, 403, 403, 403, 403, 403],
  ["PUT", "/v1/blob/profiles/none/files/a", {}, 403, 403, 403, 403, 403],
  // Donut's cloud only: closed while INTERNAL_KEY is not set
  [
    "POST",
    "/v1/internal/cleanup-excess-profiles",
    { userId: "u", maxProfiles: 0 },
    401,
    401,
    401,
    401,
    401,
  ],
];

describe("Owl server: who may call what", () => {
  let server: OwlServer;
  let member: Person;
  let readKey: string;
  let apiKey: string;

  beforeAll(async () => {
    server = await startOwlServer();
    member = server.member("Olga");
    const { store, owner } = server;
    readKey = store.createApiKey("Report", owner.id, "read").key;
    apiKey = store.createApiKey("CRM", owner.id).key;
  });

  afterAll(() => server.close());

  it.each(ROWS)("%s %s", async (method, path, body, ...expected) => {
    // Somebody new each time: one of the routes is leaving the server.
    const { token: newcomer } = server.member("Petr");
    const tokens = [undefined, newcomer, readKey, apiKey, server.owner.token];
    const seen: Expected[] = [];
    for (const token of tokens) {
      const { status } = await server.call(method, path, token, body);
      seen.push(status === 401 || status === 403 ? status : "ok");
    }
    expect(seen).toEqual(expected);
  });

  // A new route has to be added to the table, with who may call it.
  it("covers every route of the server", () => {
    const open = ["GET /", "GET /health", "GET /readyz", "POST /v1/join"];
    const elsewhere = ["GET /v1/objects/subscribe"];
    const missing = server
      .routes()
      .filter(({ name }) => ![...open, ...elsewhere].includes(name))
      .filter(
        ({ serves }) =>
          !ROWS.some(([method, path]) => serves(method, path.split("?")[0])),
      )
      .map(({ name }) => name);
    expect(missing).toEqual([]);
  });

  it("opens the event stream to people only", async () => {
    const open = async (token?: string) => {
      const stop = new AbortController();
      const response = await fetch(`${server.base}/v1/objects/subscribe`, {
        headers: token ? { authorization: `Bearer ${token}` } : {},
        signal: stop.signal,
      });
      stop.abort();
      return response.status;
    };
    expect([
      await open(),
      await open(member.token),
      await open(readKey),
      await open(apiKey),
      await open(server.owner.token),
    ]).toEqual([401, 200, 403, 403, 200]);
  });

  it("keeps an API key out however the address is written", async () => {
    for (const path of [
      "/v1/objects/list/",
      "/V1/OBJECTS/LIST",
      "//v1/objects/list",
      "/v1//objects/list",
      "/v1/%6fbjects/list",
      "/v1/objects%2flist",
    ]) {
      const { status } = await server.call("POST", path, apiKey, {
        prefix: "",
      });
      expect([path, [403, 404].includes(status)]).toEqual([path, true]);
    }
  });
});
