import assert from "node:assert/strict";
import {
  mkdir,
  mkdtemp,
  readFile,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { run } from "./export.mjs";

const KEY = "test-key-123";

/** Runs the script against `handler`, which answers `[status, body, headers]`. */
async function exporting(t, product, handler, { env, out, flags = [] } = {}) {
  const calls = [];
  const server = createServer(async (req, res) => {
    let body = "";
    for await (const chunk of req) body += chunk;
    const url = new URL(req.url, "http://localhost");
    calls.push({
      path: url.pathname,
      query: url.searchParams,
      headers: req.headers,
      body: body && JSON.parse(body),
    });
    const [status, answer, headers] = handler(calls.at(-1), calls);
    res.writeHead(status, { "Content-Type": "application/json", ...headers });
    res.end(JSON.stringify(answer));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const dir = await mkdtemp(join(tmpdir(), "owl-migrate-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const file = out ?? join(dir, "out.json");
  const lines = [];
  const slept = [];
  const go = () =>
    run(
      [product, "--out", file, ...flags],
      env ?? { ANTIDETECT_API_KEY: KEY },
      {
        base: `http://127.0.0.1:${server.address().port}`,
        sleep: async (ms) => slept.push(ms),
        log: (line) => lines.push(line),
      },
    );
  const code = await go();
  const read = async () => JSON.parse(await readFile(file, "utf8"));
  return {
    code,
    calls,
    lines,
    slept,
    file,
    read,
    go,
    output: () => lines.join("\n"),
  };
}

const octoPage = ({ query }) => {
  const page = Number(query.get("page"));
  return [
    200,
    {
      success: true,
      total_count: 2,
      data: [{ uuid: `u${page}`, title: `P${page}` }],
    },
  ];
};

test("Octo: every page is read, with its token header, into a private file", async (t) => {
  const result = await exporting(t, "octo", octoPage);
  assert.equal(result.code, 0);
  assert.equal(result.calls.length, 2);
  assert.equal(result.calls[0].headers["x-octo-api-token"], KEY);
  const file = await result.read();
  assert.equal(file.owl_profiles, 1);
  assert.equal(file.incomplete, false);
  assert.deepEqual(
    file.profiles.map((p) => p.name),
    ["P0", "P1"],
  );
  assert.equal((await stat(result.file)).mode & 0o777, 0o600);
  assert.match(result.output(), /cookie/);
  assert.ok(!result.output().includes(KEY));
});

test("Dolphin: follows the cursor and adds cookies", async (t) => {
  const result = await exporting(t, "dolphin", ({ path, query, body }) => {
    if (path === "/cookies/export") {
      return body.browserProfileId === 2
        ? [400, { success: false }]
        : [200, { success: true, cookies: [{ name: "s" }] }];
    }
    return query.get("cursor")
      ? [200, { data: [{ id: 2, name: "B" }], next_page_url: null }]
      : [
          200,
          {
            data: [{ id: 1, name: "A" }],
            next_page_url:
              "https://elsewhere.example/browser_profiles/list-cursor?cursor=abc",
          },
        ];
  });
  assert.equal(result.code, 0);
  assert.equal(result.calls[0].query.get("with_proxy_credentials"), "true");
  const { profiles } = await result.read();
  assert.deepEqual(
    profiles.map((p) => [p.name, p.cookies?.length]),
    [
      ["A", 1],
      ["B", undefined],
    ],
  );
  assert.match(result.output(), /Без cookie остались профили: 1/);
});

test("Dolphin: a plan without cookie export still gives the profiles", async (t) => {
  const result = await exporting(t, "dolphin", ({ path }) =>
    path === "/cookies/export"
      ? [402, {}]
      : [
          200,
          {
            data: [
              { id: 1, name: "A" },
              { id: 2, name: "B" },
            ],
            next_page_url: null,
          },
        ],
  );
  assert.equal(result.code, 0);
  assert.equal(
    result.calls.filter((c) => c.path === "/cookies/export").length,
    1,
  );
  assert.match(result.output(), /тариф не отдаёт/);
});

test("AdsPower: pages until an empty one, takes saved proxies and cookies", async (t) => {
  const cookies = JSON.stringify([
    { name: "s", session: true, expires: 2000000000 },
  ]);
  const result = await exporting(t, "adspower", ({ path, body }) => {
    if (path === "/api/v2/proxy-list/list") {
      return [
        200,
        {
          code: 0,
          data: {
            list: [
              {
                type: "socks5",
                host: "h",
                port: "1",
                related_profile_no: ["7"],
              },
            ],
          },
        },
      ];
    }
    if (path === "/api/v2/browser-profile/cookies") {
      return [200, { code: 0, data: { cookies } }];
    }
    const list =
      body.page === 1
        ? [
            {
              profile_id: "x",
              profile_no: "7",
              name: "A",
              user_proxy_config: { proxy_soft: "no_proxy" },
            },
          ]
        : [];
    return [200, { code: 0, data: { list } }];
  });
  assert.equal(result.code, 0);
  const [profile] = (await result.read()).profiles;
  assert.equal(profile.proxy, "socks5://h:1");
  assert.equal(profile.cookies[0].session, false);
});

test("AdsPower: a refusal for frequency in the body is waited out", async (t) => {
  const result = await exporting(t, "adspower", (_call, calls) =>
    calls.length === 1
      ? [200, { code: -1, msg: "Too many request per second, please check" }]
      : [200, { code: 0, data: { list: [] } }],
  );
  assert.equal(result.code, 0);
  assert.ok(result.slept.includes(60_000));
});

test("GoLogin: pages and cookies", async (t) => {
  const result = await exporting(t, "gologin", ({ path, query }) => {
    if (path.endsWith("/cookies")) return [200, [{ name: "s" }]];
    const page = query.get("page");
    return [
      200,
      { allProfilesCount: 2, profiles: [{ id: `g${page}`, name: `G${page}` }] },
    ];
  });
  assert.equal(result.code, 0);
  assert.deepEqual(
    (await result.read()).profiles.map((p) => p.cookies.length),
    [1, 1],
  );
});

test("429 waits for Retry-After and goes on", async (t) => {
  const result = await exporting(t, "octo", (call, calls) =>
    calls.length === 1 ? [429, {}, { "Retry-After": "7" }] : octoPage(call),
  );
  assert.equal(result.code, 0);
  assert.ok(result.slept.includes(7000));
});

test("GoLogin is not asked again after a 429, which revokes the key", async (t) => {
  const result = await exporting(t, "gologin", () => [429, {}]);
  assert.equal(result.code, 1);
  assert.equal(result.calls.length, 1);
  assert.match(result.output(), /новый ключ/);
});

for (const [product, status, message] of [
  ["dolphin", 402, /Тариф/],
  ["octo", 401, /Ключ API не принят/],
]) {
  test(`${product}: ${status} is explained and nothing is written`, async (t) => {
    const result = await exporting(t, product, () => [
      status,
      { msg: `bad ${KEY}` },
    ]);
    assert.equal(result.code, 1);
    assert.match(result.output(), message);
    assert.ok(!result.output().includes(KEY));
    await assert.rejects(stat(result.file));
  });
}

test("AdsPower: a wrong key is told in its words, without the key", async (t) => {
  const result = await exporting(t, "adspower", () => [
    200,
    { code: -1, msg: `invalid api-key ${KEY}` },
  ]);
  assert.equal(result.code, 1);
  assert.match(result.output(), /invalid api-key \*\*\*/);
});

test("a failure half way keeps what was read, and the next run goes on", async (t) => {
  let broken = true;
  const result = await exporting(t, "gologin", ({ path, query }) => {
    if (path.endsWith("/cookies")) return [200, []];
    const page = query.get("page");
    if (page === "2" && broken) return [500, {}];
    return [
      200,
      { allProfilesCount: 2, profiles: [{ id: `g${page}`, name: `G${page}` }] },
    ];
  });
  assert.equal(result.code, 1);
  assert.equal((await result.read()).incomplete, true);
  assert.match(result.output(), /ещё раз/);

  broken = false;
  const before = result.calls.length;
  assert.equal(await result.go(), 0);
  const again = result.calls.slice(before).map((c) => c.path);
  assert.deepEqual(
    again.filter((p) => p.endsWith("/cookies")),
    ["/browser/g2/cookies"],
  );
  assert.equal((await result.read()).profiles.length, 2);
});

test("an existing file is not overwritten", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "owl-migrate-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const out = join(dir, "mine.json");
  await writeFile(out, "mine");
  const result = await exporting(t, "octo", octoPage, { out });
  assert.equal(result.code, 1);
  assert.equal(await readFile(out, "utf8"), "mine");
});

test("no key, no request", async (t) => {
  const result = await exporting(t, "octo", octoPage, { env: {} });
  assert.equal(result.code, 2);
  assert.equal(result.calls.length, 0);
});

/** A folder that is a git repository: a clone's, or a worktree's with a file. */
async function repository(t, isWorktree) {
  const dir = await mkdtemp(join(tmpdir(), "owl-migrate-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const git = join(dir, ".git");
  await (isWorktree ? writeFile(git, "gitdir: elsewhere") : mkdir(git));
  await mkdir(join(dir, "inner"));
  return dir;
}

test("a file with passwords is not written into a git repository", async (t) => {
  const clone = await repository(t, false);
  const worktree = await repository(t, true);
  const outside = await mkdtemp(join(tmpdir(), "owl-migrate-"));
  t.after(() => rm(outside, { recursive: true, force: true }));
  await symlink(join(clone, "inner"), join(outside, "link"));
  for (const folder of [
    clone,
    join(clone, "inner"),
    worktree,
    join(outside, "link"),
  ]) {
    const out = join(folder, "octo.json");
    const result = await exporting(t, "octo", octoPage, { out });
    assert.equal(result.code, 2, folder);
    assert.equal(result.calls.length, 0, folder);
    assert.match(result.output(), /--allow-in-repo/);
    await assert.rejects(stat(out));
  }
});

test("a git repository is written into when the flag asks for it", async (t) => {
  const out = join(await repository(t, false), "octo.json");
  const flags = ["--allow-in-repo"];
  const result = await exporting(t, "octo", octoPage, { out, flags });
  assert.equal(result.code, 0);
  assert.equal((await result.read()).profiles.length, 2);
});

test("a folder that does not exist is told before anything is asked", async (t) => {
  const out = join(tmpdir(), "owl-migrate-missing", "octo.json");
  const result = await exporting(t, "octo", octoPage, { out });
  assert.equal(result.code, 2);
  assert.equal(result.calls.length, 0);
  assert.match(result.output(), /owl-migrate-missing/);
});
