import {
  mkdtempSync,
  readdirSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import {
  type DiskChange,
  DiskFullError,
  DiskObjectStore,
  InvalidKeyError,
} from "./disk-object-store.js";

async function textOf(stream: Readable): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of stream) chunks.push(chunk as Buffer);
  return Buffer.concat(chunks).toString("utf8");
}

describe("DiskObjectStore", () => {
  let dir: string;
  let store: DiskObjectStore;

  beforeEach(async () => {
    dir = mkdtempSync(join(tmpdir(), "owl-disk-"));
    store = new DiskObjectStore(dir);
    await store.ensureReady();
  });

  afterEach(() => {
    rmSync(dir, { recursive: true, force: true });
  });

  const temporary = () => readdirSync(join(dir, "tmp"));

  describe("listing", () => {
    const KEYS = [
      "a.txt",
      "a/1",
      "a/2/x",
      "a/2/y",
      "a/3",
      "ab/1",
      "profiles/p1/files/Default/Cookies",
      "profiles/p1/manifest.json",
      "profiles/p10/manifest.json",
      "profiles/p2/manifest.json",
      "z",
    ];

    beforeEach(async () => {
      for (const key of [...KEYS].reverse()) await store.put(key, key);
    });

    const pages = async (prefix: string, size: number, delimiter?: string) => {
      const keys: string[] = [];
      const folders: string[] = [];
      let token: string | undefined;
      do {
        const page = await store.list(prefix, size, token, delimiter);
        keys.push(...page.objects.map(({ key }) => key));
        folders.push(...page.commonPrefixes);
        token = page.nextToken;
      } while (token);
      return { keys, folders };
    };

    it.each([1, 2, 3, 1000])(
      "gives every key once, in S3's order, %i at a time",
      async (size) => {
        for (const prefix of ["", "a", "a/", "a/2", "profiles/p1", "none"]) {
          expect((await pages(prefix, size)).keys).toEqual(
            [...KEYS].sort().filter((key) => key.startsWith(prefix)),
          );
        }
      },
    );

    it.each([1, 2, 1000])("names each folder once, %i at a time", async (n) => {
      expect(await pages("profiles/", n, "/")).toEqual({
        keys: [],
        folders: ["profiles/p1/", "profiles/p10/", "profiles/p2/"],
      });
    });
  });

  it("takes away folders a removal leaves empty, and no others", async () => {
    await store.put("profiles/p1/files/Default/Cookies", "x");
    await store.put("profiles/p2/manifest.json", "x");
    await store.delete("profiles/p1/files/Default/Cookies");
    expect(readdirSync(join(dir, "objects", "profiles"))).toEqual(["p2"]);
    expect(readdirSync(join(dir, "meta", "profiles"))).toEqual(["p2"]);
  });

  it("keeps a file whose name is as long as the disk allows", async () => {
    const key = `profiles/p1/files/${"n".repeat(255)}`;
    await store.put(key, "x", undefined, { "updated-at": "7" });
    expect((await store.head(key))?.metadata).toEqual({ "updated-at": "7" });
    await expect(store.put(`${key}n`, "x")).rejects.toThrow(InvalidKeyError);
  });

  it("does not date an object by what was written for another version", async () => {
    await store.put("proxies/a.json", "old!", undefined, { "updated-at": "1" });
    // What a crash between the two renames leaves: new bytes, old description.
    const path = join(dir, "objects", "proxies", "a.json");
    writeFileSync(path, "new!");
    utimesSync(path, 5_000_000_000, 5_000_000_000);
    expect((await store.head("proxies/a.json"))?.metadata).toBeUndefined();
  });

  it("knows its files again after a copy that keeps whole seconds", async () => {
    await store.put("proxies/a.json", "x", undefined, { "updated-at": "1" });
    const path = join(dir, "objects", "proxies", "a.json");
    const seconds = Math.floor(statSync(path).mtimeMs / 1000);
    utimesSync(path, seconds, seconds);
    expect((await store.head("proxies/a.json"))?.metadata).toEqual({
      "updated-at": "1",
    });
  });

  it("keeps an object and its date together when several write it at once", async () => {
    for (let round = 0; round < 20; round++) {
      await Promise.all(
        ["1", "2", "3", "4"].map((author) =>
          store.put("proxies/a.json", author, undefined, {
            "updated-at": author,
          }),
        ),
      );
      const opened = await store.open("proxies/a.json");
      expect(await textOf(opened?.stream as Readable)).toBe(
        opened?.head.metadata?.["updated-at"],
      );
    }
  });

  it("reads the whole of the version it opened while another replaces it", async () => {
    await store.put("manifest.json", "first");
    const opened = await store.open("manifest.json");
    await store.put("manifest.json", "a longer second version");
    expect(await textOf(opened?.stream as Readable)).toBe("first");
    expect(opened?.head.size).toBe(5);
  });

  it("refuses to fill the disk, and leaves nothing behind", async () => {
    const full = new DiskObjectStore(dir, Number.MAX_SAFE_INTEGER);
    const upload = Readable.from([Buffer.from("x")]);
    await expect(full.put("a", upload)).rejects.toThrow(DiskFullError);
    // What the server itself notes down, such as a deletion mark, still fits.
    await expect(full.put("tombstones/a", "x")).resolves.toBeDefined();
    await expect(full.assertWritable()).rejects.toThrow(DiskFullError);
    await expect(store.assertWritable()).resolves.toBeUndefined();
    expect(temporary()).toEqual([]);
  });

  it("leaves nothing of an upload that breaks off", async () => {
    const broken = Readable.from(
      (async function* () {
        yield Buffer.from("half");
        throw new Error("connection lost");
      })(),
    );
    await expect(store.put("a", broken)).rejects.toThrow("connection lost");
    expect(temporary()).toEqual([]);
    expect(await store.head("a")).toBeNull();
  });

  it("copies an object with its description, apart from the first", async () => {
    await store.put("a", "one", "text/plain", { "updated-at": "1" });
    expect(await store.copy("a", "copies/a")).toBe(true);
    await store.put("a", "two");
    const copy = await store.open("copies/a");
    expect(await textOf(copy?.stream as Readable)).toBe("one");
    expect(copy?.head).toMatchObject({
      contentType: "text/plain",
      metadata: { "updated-at": "1" },
    });
    // Back again, and once more onto the very same file.
    expect(await store.copy("copies/a", "a")).toBe(true);
    expect(await store.copy("copies/a", "a")).toBe(true);
    expect((await store.head("a"))?.size).toBe(3);
    expect(await store.copy("missing", "b")).toBe(false);
    expect(temporary()).toEqual([]);
  });

  it("tells what is written and removed as it happens", async () => {
    const told: DiskChange[] = [];
    store.changes.subscribe((change) => told.push(change));
    await store.put("a", "one");
    await store.delete("a");
    await store.delete("a");
    expect(told.map(({ type, key }) => `${type} ${key}`)).toEqual([
      "change a",
      "delete a",
    ]);
  });
});
