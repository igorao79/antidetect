import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

test("Vercel and Cloudflare send the same headers", () => {
  const cloudflare = {};
  let path = "";
  for (const line of read("../public/_headers").split("\n")) {
    if (!line.trim()) continue;
    if (!line.startsWith(" ")) {
      path = line.trim().replace("/*", "/(.*)");
      cloudflare[path] = {};
      continue;
    }
    const [name, ...value] = line.trim().split(": ");
    cloudflare[path][name] = value.join(": ");
  }
  const vercel = Object.fromEntries(
    JSON.parse(read("../vercel.json")).headers.map((rule) => [
      rule.source,
      Object.fromEntries(rule.headers.map(({ key, value }) => [key, value])),
    ]),
  );
  assert.deepEqual(vercel, cloudflare);
});
