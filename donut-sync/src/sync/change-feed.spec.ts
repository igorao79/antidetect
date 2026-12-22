import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { HeadObjectCommand, type S3Client } from "@aws-sdk/client-s3";
import { Logger } from "@nestjs/common";
import type { Subscription } from "rxjs";
import { DiskObjectStore } from "../storage/disk-object-store.js";
import { diskChanges, polledChanges, WATCHED_FOLDERS } from "./change-feed.js";
import type { SubscribeEventDto } from "./dto/sync.dto.js";

const POLL_MS = 20;
const logger = new Logger("test");
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(check: () => boolean): Promise<void> {
  for (let tries = 0; !check(); tries++) {
    if (tries > 200) throw new Error("It did not happen in two seconds");
    await pause(10);
  }
}

describe("the change feed", () => {
  let told: string[];
  let subscription: Subscription;
  const tell = (event: SubscribeEventDto) => {
    told.push(`${event.type} ${event.key}`);
  };

  beforeEach(() => {
    told = [];
    logger.localInstance.error = () => undefined;
  });
  afterEach(() => subscription?.unsubscribe());

  it("watches every folder the app takes events of", () => {
    const app = join(process.cwd(), "..", "src-tauri", "src", "sync");
    const events = readFileSync(join(app, "subscription.rs"), "utf8");
    const kinds = readFileSync(join(app, "config_entities.rs"), "utf8");
    // `teams/` is only a scope in front of the folders themselves.
    const handled = [...events.matchAll(/starts_with\("([a-z_]+\/)"\)/g)]
      .map((match) => match[1])
      .filter((folder) => folder !== "teams/");
    const folders = /fn folder\(self\)[\s\S]*?\n {2}}/.exec(kinds)?.[0] ?? "";
    const configs = [...folders.matchAll(/=> "([a-z_]+)"/g)].map(
      (match) => `${match[1]}/`,
    );
    expect(handled).toContain("extension_groups/");
    expect(configs).toContain("statuses/");
    expect([...WATCHED_FOLDERS].sort()).toEqual(
      [...new Set([...handled, ...configs])].sort(),
    );
  });

  describe("on disk storage", () => {
    let dir: string;
    let store: DiskObjectStore;

    beforeEach(async () => {
      dir = mkdtempSync(join(tmpdir(), "owl-feed-"));
      store = new DiskObjectStore(dir);
      await store.ensureReady();
    });
    afterEach(() => rmSync(dir, { recursive: true, force: true }));

    it("tells what is there, then each change once", async () => {
      await store.put("proxies/a.json", "a");
      await store.put("snapshots/profiles/p1/x/manifest.json", "hidden");
      subscription = diskChanges(store, [""], POLL_MS, logger).subscribe(tell);
      await until(() => told.length === 1);
      for (let version = 0; version < 5; version++) {
        await store.put("vpns/v.json", `${version}`);
      }
      await store.delete("proxies/a.json");
      await until(() => told.includes("delete proxies/a.json"));
      expect(told[0]).toBe("change proxies/a.json");
      expect(told).toContain("change vpns/v.json");
      expect(told.some((line) => line.includes("snapshots"))).toBe(false);
    });

    it("tells what changed while the first listing was read", async () => {
      await store.put("proxies/a.json", "a");
      const listAll = store.listAll.bind(store);
      store.listAll = async (prefix) => {
        const found = await listAll(prefix);
        await pause(POLL_MS);
        return found;
      };
      subscription = diskChanges(store, [""], POLL_MS, logger).subscribe(tell);
      await pause(POLL_MS * 3);
      await store.delete("proxies/a.json");
      await until(() => told.includes("delete proxies/a.json"));
      expect(told).toEqual(["change proxies/a.json", "delete proxies/a.json"]);
    });

    it("carries more objects than fit on a call stack", async () => {
      const lastModified = new Date();
      store.listAll = async (prefix) =>
        prefix === "profiles/"
          ? Array.from({ length: 200_000 }, (_, n) => ({
              key: `profiles/p/files/${n}`,
              size: 1,
              lastModified,
            }))
          : [];
      subscription = diskChanges(store, [""], POLL_MS, logger).subscribe(tell);
      await until(() => told.length === 200_000);
    });
  });

  describe("on S3 storage", () => {
    let objects: Map<string, Date>;
    let manifest: string;
    let listMs: number;
    let broken: boolean;

    const s3 = {
      async send(command: unknown) {
        if (command instanceof HeadObjectCommand) return { ETag: manifest };
        const Contents = [...objects].map(([Key, LastModified]) => ({
          Key,
          LastModified,
        }));
        await pause(listMs);
        if (broken) throw new Error("S3 is away");
        return { Contents };
      },
    } as unknown as S3Client;

    beforeEach(() => {
      objects = new Map([["proxies/a.json", new Date(1)]]);
      manifest = "1";
      listMs = 0;
      broken = false;
      subscription = polledChanges(s3, "b", [""], POLL_MS, logger).subscribe(
        tell,
      );
    });

    it("delivers a change however long the listing takes", async () => {
      await until(() => told.length === 1);
      listMs = POLL_MS * 5;
      objects.set("extensions/e.json", new Date(2));
      manifest = "2";
      await until(() => told.length === 2);
      expect(told[1]).toBe("change extensions/e.json");
    });

    it("never takes a failed listing for a removal", async () => {
      await until(() => told.length === 1);
      broken = true;
      objects.set("groups/g.json", new Date(2));
      manifest = "2";
      await pause(POLL_MS * 5);
      expect(told).toHaveLength(1);
      broken = false;
      await until(() => told.length === 2);
      expect(told[1]).toBe("change groups/g.json");
    });
  });
});
