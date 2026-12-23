import { mkdtempSync, rmSync } from "node:fs";
import { readdir, readFile, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { buffer, text } from "node:stream/consumers";
import {
  CopyObjectCommand,
  DeleteObjectsCommand,
  PutObjectCommand,
  type S3Client,
} from "@aws-sdk/client-s3";
import { Logger } from "@nestjs/common";
import { Blake3 } from "../storage/blake3.js";
import { DiskObjectStore } from "../storage/disk-object-store.js";
import { DiskS3Client } from "../storage/disk-s3-client.js";
import { RestorePoints } from "./restore-points.js";

const ROOT = "profiles/p1/";
const COOKIES = `${ROOT}files/Default/Cookies`;
const MANIFEST = `${ROOT}manifest.json`;

/** A manifest as the app writes it, over files by their path. */
function manifestOf(files: Record<string, string>, more: object = {}): string {
  return JSON.stringify({
    files: Object.entries(files).map(([path, bytes]) => ({
      path,
      size: bytes.length,
      hash: new Blake3().update(Buffer.from(bytes)).hex(),
    })),
    ...more,
  });
}

/** What a folder takes on the disk; a file linked twice counts once. */
async function usage(folder: string): Promise<number> {
  const seen = new Map<number, number>();
  for (const name of await readdir(folder, { recursive: true })) {
    const info = await stat(join(folder, name));
    if (info.isFile()) seen.set(info.ino, info.size);
  }
  return [...seen.values()].reduce((sum, size) => sum + size, 0);
}

describe("restore points", () => {
  let dir: string;
  let store: DiskObjectStore;
  let points: RestorePoints;
  /** The server after a restart. */
  let start: () => RestorePoints;
  /** Fails the storage command it answers true for. */
  let breaks: (command: unknown) => boolean;
  /** What the server says went wrong. */
  let errors: jest.SpyInstance;

  beforeEach(async () => {
    errors = jest.spyOn(Logger.prototype, "error").mockReturnValue(undefined);
    jest.spyOn(Logger.prototype, "warn").mockReturnValue(undefined);
    dir = mkdtempSync(join(tmpdir(), "owl-points-"));
    store = new DiskObjectStore(dir);
    const disk = new DiskS3Client(store);
    breaks = () => false;
    const s3 = {
      async send(command: Parameters<DiskS3Client["send"]>[0]) {
        if (breaks(command)) throw new Error("The storage is away");
        return disk.send(command);
      },
    } as unknown as S3Client;
    start = () => new RestorePoints(s3, "b", store, (id) => id !== "gone");
    points = start();
    await store.ensureReady();
    await publish("monday");
  });
  afterEach(() => {
    jest.restoreAllMocks();
    rmSync(dir, { recursive: true, force: true });
  });

  /** A device's sync: the files, then the manifest. */
  const publish = async (
    cookies: string,
    more: Record<string, string> = {},
  ) => {
    const files = { "Default/Cookies": cookies, ...more };
    for (const [path, bytes] of Object.entries(files)) {
      await store.put(`${ROOT}files/${path}`, bytes);
    }
    await store.put(MANIFEST, manifestOf(files));
  };
  const keep = () => points.create("", ROOT, "manual");
  const restore = (id: string) => points.restore("", ROOT, id);
  const listed = () => points.list("", ROOT);
  const ids = async () => (await listed()).map(({ id }) => id);
  const read = async (key: string) => {
    const opened = await store.open(key);
    return opened && (await text(opened.stream));
  };
  const live = () => read(COOKIES);
  const manifest = async () => JSON.parse((await read(MANIFEST)) ?? "null");
  /** The files the live manifest names, by their sizes. */
  const named = async () =>
    (await manifest())?.files.map(({ size }: { size: number }) => size);
  /** Monday's point, with Tuesday's files live. */
  const tuesday = async () => {
    const { id } = await keep();
    await publish("a later day", { new: "x" });
    return id;
  };
  const kept = async () =>
    (await store.listAll("snapshots/")).map(({ key }) => key);

  it("can bring back the oldest one listed", async () => {
    const oldest = await keep();
    await publish("a later day");
    await keep();
    await keep();
    expect(await ids()).toContain(oldest.id);

    // An earlier app keeps what is there now itself, as a fourth point.
    const safety = await keep();
    await restore(oldest.id);
    expect(await live()).toBe("monday");
    expect((await ids())[0]).toBe(safety.id);
  });

  it("never offers one that is partly removed", async () => {
    const { id } = await keep();
    let removals = 0;
    breaks = (command) =>
      command instanceof DeleteObjectsCommand && ++removals === 2;
    await expect(points.remove("", ROOT, id)).rejects.toThrow();
    expect(await kept()).not.toEqual([]);
    expect(await ids()).toEqual([]);
  });

  it("changes nothing for one whose files are not all there", async () => {
    const { id } = await keep();
    await publish("a later day");
    await store.delete(`snapshots/${COOKIES.replace("p1/", `p1/${id}/`)}`);
    await expect(restore(id)).rejects.toMatchObject({
      response: { code: "SNAPSHOT_NOT_FOUND" },
    });
    expect(await live()).toBe("a later day");
  });

  it("changes nothing for one whose files are damaged", async () => {
    const id = await tuesday();
    const file = `snapshots/${ROOT}${id}/files/Default/Cookies`;
    const linkedAt = await points.settled(COOKIES);
    await store.put(file, "mon");
    await expect(restore(id)).rejects.toMatchObject({
      response: { code: "SNAPSHOT_DAMAGED" },
    });
    expect(await named()).toEqual(["a later day".length, 1]);
    expect(await live()).toBe("a later day");
    // Nor for the syncs that are under way.
    expect(await points.settled(COOKIES)).toBe(linkedAt);
  });

  it("brings one back that was a mix from the start", async () => {
    await store.put(COOKIES, "sunday");
    const { id, incomplete } = await keep();
    expect(incomplete).toBe(true);
    await publish("a later day");
    await restore(id);
    expect(await live()).toBe("sunday");
  });

  it("leaves nothing of one that could not be made", async () => {
    let copies = 0;
    breaks = (command) =>
      command instanceof CopyObjectCommand && ++copies === 2;
    await expect(keep()).rejects.toThrow();
    expect(await kept()).toEqual([]);
  });

  it("clears what a server that stopped halfway left, and nothing newer", async () => {
    const stray = (stamp: string) => `snapshots/${ROOT}${stamp}-abcd/files/a`;
    const now = new Date().toISOString().replace(/[-:]|\.\d+/g, "");
    await store.put(stray("20260101T000000Z"), "old");
    await store.put(stray(now), "being made");
    const { id } = await keep();
    const left = await kept();
    expect(left).not.toContain(stray("20260101T000000Z"));
    expect(left).toContain(stray(now));
    expect(await ids()).toEqual([id]);
  });

  it("shows a restored copy only when it is whole, as the newest", async () => {
    const id = await tuesday();
    const told: string[] = [];
    store.changes.subscribe(({ type, key }) => {
      if (key.startsWith(ROOT)) told.push(`${type} ${key.slice(ROOT.length)}`);
    });
    const before = Date.now();
    expect(await restore(id)).toMatchObject({
      restored: 1,
      removed: 1,
      published: true,
    });
    expect(told).toEqual([
      "delete manifest.json",
      "change files/Default/Cookies",
      "delete files/new",
      "change manifest.json",
    ]);
    const { updatedAt, restoredAt } = await manifest();
    expect(await named()).toEqual(["monday".length]);
    expect(restoredAt).toBeGreaterThanOrEqual(before);
    expect(Date.parse(updatedAt)).toBe(restoredAt);
    // The point stays what it was, for another time, beside what it replaced.
    expect(await ids()).toEqual([expect.any(String), id]);
    expect((await listed())[0].kind).toBe("before");
  });

  it("keeps everyone out of the profile until it is done", async () => {
    const id = await tuesday();
    const work = restore(id);
    const seen = points.settled(COOKIES).then(named);
    await points.settled("profiles/p2/manifest.json");
    expect(await seen).toEqual(["monday".length]);
    await work;
    await points.settled(COOKIES);
  });

  it("leaves the manifest to the app when it cannot read it", async () => {
    await store.put(MANIFEST, "sealed by the team's key");
    const { id } = await keep();
    expect(await restore(id)).toMatchObject({ published: false });
    expect(await manifest()).toBeNull();
    // Without the app nobody can finish that one.
    await store.put("snapshots/restoring/x", "{}");
    await start().finishInterrupted();
    expect(await manifest()).toBeNull();
    expect(await store.head("snapshots/restoring/x")).toBeNull();
  });

  describe("a restore that breaks off", () => {
    let id: string;
    /** The copy a restore begins with is let through. */
    const breakOff = async (point = id) => {
      let begun = false;
      breaks = (command) => {
        begun ||=
          command instanceof PutObjectCommand &&
          Boolean(command.input.Key?.startsWith("snapshots/restoring/"));
        return begun && command instanceof CopyObjectCommand;
      };
      await expect(restore(point)).rejects.toThrow();
    };
    beforeEach(async () => {
      id = await tuesday();
      await breakOff();
    });
    const works = () => {
      breaks = () => false;
    };

    it("is finished before the profile is read or written again", async () => {
      expect(await manifest()).toBeNull();
      works();
      await points.settled(COOKIES);
      expect(await named()).toEqual(["monday".length]);
      expect(await live()).toBe("monday");
      expect(await store.head(`${ROOT}files/new`)).toBeNull();
    });

    it("lets nobody at the profile while it cannot be finished", async () => {
      const blocked = { response: { code: "RESTORE_UNFINISHED" } };
      await expect(points.settled(COOKIES)).rejects.toMatchObject(blocked);
      await expect(keep()).rejects.toMatchObject(blocked);
      await expect(points.remove("", ROOT, id)).rejects.toMatchObject(blocked);
      // Said once, however often it is asked for.
      expect(errors).toHaveBeenCalledTimes(1);
      await points.settled("profiles/p2/manifest.json");
      works();
      await points.settled(COOKIES);
      expect(await live()).toBe("monday");
    });

    /** What a disk lost of a version. */
    const lose = async (point: string) => {
      works();
      await store.delete(`snapshots/${ROOT}${point}/files/Default/Cookies`);
    };
    const replaced = async () =>
      (await kept())
        .filter((key) => key.endsWith("/snapshot.json"))
        .map((key) => key.split("/")[3])
        .filter((point) => point !== id)[0];

    it("gives back what was there when the version is lost", async () => {
      await lose(id);
      points = start();
      await points.finishInterrupted();
      expect(await named()).toEqual(["a later day".length, 1]);
      expect(await live()).toBe("a later day");
      expect(await read(`${ROOT}files/new`)).toBe("x");
      expect(errors).not.toHaveBeenCalled();
      // As if nobody had restored anything: every device goes on from there.
      expect((await manifest()).restoredAt).toBeUndefined();
      await keep();
    });

    const NOTE = `snapshots/restoring/${encodeURIComponent(ROOT)}`;
    /** Monday is back, and another restore, whose version is lost, found its
     * files in the version it came from. */
    const loseTheNext = async () => {
      works();
      await points.settled(COOKIES);
      const brought = await read(MANIFEST);
      const next = await replaced();
      await breakOff(next);
      expect(JSON.parse((await read(NOTE)) ?? "")).toMatchObject({
        before: id,
      });
      await lose(next);
      points = start();
      return brought;
    };

    it("gives back the manifest it took, not that of a version with the same files", async () => {
      const brought = await loseTheNext();
      await points.finishInterrupted();
      expect(await live()).toBe("monday");
      expect(await read(MANIFEST)).toBe(brought);
      // So a device that was away still hears of the restore before.
      expect((await manifest()).restoredAt).toBeGreaterThan(0);
    });

    it("goes by the version where an earlier server noted no manifest", async () => {
      await loseTheNext();
      const { replaced: _, ...earlier } = JSON.parse((await read(NOTE)) ?? "");
      await store.put(NOTE, JSON.stringify(earlier));
      await points.finishInterrupted();
      expect(await named()).toEqual(["monday".length]);
      expect(await live()).toBe("monday");
      expect(await store.head(NOTE)).toBeNull();
    });

    it("gives back a sealed manifest byte by byte", async () => {
      works();
      await points.settled(COOKIES);
      const sealed = Buffer.from([0xff, 0x00, 0xfe, 0x80, 0x0a]);
      await store.put(MANIFEST, sealed);
      await breakOff();
      await lose(id);
      await start().finishInterrupted();
      const opened = await store.open(MANIFEST);
      expect(opened && (await buffer(opened.stream))).toEqual(sealed);
    });

    it("keeps the profile closed when that is lost too, until it leaves", async () => {
      await lose(id);
      await lose(await replaced());
      points = start();
      await points.finishInterrupted();
      expect(errors).toHaveBeenCalledTimes(1);
      await expect(points.settled(COOKIES)).rejects.toMatchObject({
        response: { code: "RESTORE_UNFINISHED" },
      });
      await points.leave("", ROOT, async () => {
        for (const { key } of await store.listAll(ROOT)) {
          await store.delete(key);
        }
      });
      await publish("shared again");
      expect(await points.settled(COOKIES)).toBe(0);
      await keep();
    });

    it("does not hold up the others that broke off", async () => {
      await lose(id);
      await lose(await replaced());
      const other = ROOT.replace("p1", "p2");
      await store.put(
        `snapshots/restoring/${encodeURIComponent(other)}`,
        JSON.stringify({ scope: "", root: other, id, manifest: null }),
      );
      points = start();
      await points.finishInterrupted();
      expect(await points.settled(`${other}manifest.json`)).toBe(0);
      const notes = await store.listAll("snapshots/restoring/");
      expect(notes.map(({ key }) => key)).toEqual([
        `snapshots/restoring/${encodeURIComponent(ROOT)}`,
      ]);
    });

    it("can be made again, and undone", async () => {
      works();
      await restore(id);
      expect(await named()).toEqual(["monday".length]);
      const [before] = (await listed()).filter(({ kind }) => kind === "before");
      await restore(before.id);
      expect(await live()).toBe("a later day");
      expect(await read(`${ROOT}files/new`)).toBe("x");
    });

    it("is finished when the server starts again, or by the first to ask", async () => {
      works();
      points = start();
      await points.settled(COOKIES);
      expect(await live()).toBe("monday");

      await publish("wednesday");
      await breakOff();
      works();
      await start().finishInterrupted();
      expect(await named()).toEqual(["monday".length]);
      expect(await live()).toBe("monday");
    });

    it("gives way to a copy that was published since", async () => {
      await publish("wednesday");
      works();
      points = start();
      await points.finishInterrupted();
      expect(await named()).toEqual(["wednesday".length]);
      expect(await live()).toBe("wednesday");
    });
  });

  it("does not touch the profile when there is no room to begin", async () => {
    const id = await tuesday();
    breaks = (command) => command instanceof PutObjectCommand;
    await expect(restore(id)).rejects.toThrow();
    breaks = () => false;
    expect(await named()).toEqual(["a later day".length, 1]);
    expect(await live()).toBe("a later day");
  });

  describe("what a restore replaced", () => {
    it("is still there after five restores in a row", async () => {
      const versions: string[] = [];
      for (const day of ["one", "two", "three"]) {
        await publish(day);
        versions.push((await keep()).id);
      }
      await publish("never saved by hand");
      for (let n = 0; n < 5; n++) await restore(versions[n % 3]);

      const keptBefore = (await listed()).filter(
        ({ kind }) => kind === "before",
      );
      expect(keptBefore).toHaveLength(1);
      expect(await ids()).toEqual(expect.arrayContaining(versions));
      await restore(keptBefore[0].id);
      expect(await live()).toBe("never saved by hand");
    });

    it("is there too when each of them was used in between", async () => {
      const { id } = await keep();
      await publish("the first");
      for (let n = 0; n < 5; n++) {
        await restore(id);
        await publish(`used ${n}`);
      }
      const keptBefore = (await listed()).filter(
        ({ kind }) => kind === "before",
      );
      expect(keptBefore).toHaveLength(5);
      await restore(keptBefore[4].id);
      expect(await live()).toBe("the first");
    });

    it("is not pushed out where a saved version already had it", async () => {
      const { id: monday } = await keep();
      await publish("tuesday");
      const { id: saved } = await points.create("", ROOT, "auto");
      await restore(monday);
      expect(await ids()).toEqual([saved, monday]);
      for (let n = 0; n < 6; n++) await points.create("", ROOT, "auto");
      expect(await ids()).toContain(saved);
    });

    it("is copied once when the app asks for it first", async () => {
      const id = await tuesday();
      const { id: first } = await points.create("", ROOT, "before", id);
      const { before } = await restore(id);
      expect(before?.id).toBe(first);
      expect(await ids()).toEqual([first, id]);
    });
  });

  it("holds the version it brought back against what is made after", async () => {
    const { id } = await points.create("", ROOT, "auto");
    await publish("a later day");
    for (let n = 0; n < 2; n++) await points.create("", ROOT, "auto");
    await restore(id);
    // Other devices put their own copies beside it as they take it.
    for (let n = 0; n < 6; n++) await points.create("", ROOT, "auto");
    expect(await ids()).toContain(id);
    await restore(id);
    expect(await live()).toBe("monday");
  });

  it("counts everyone's own versions, and together those of who left", async () => {
    const make = (by?: string) =>
      points.create("", ROOT, "manual", undefined, by);
    const olgas = await make("olga");
    const left = await make("gone");
    const early = await make();
    for (let n = 0; n < 6; n++) await make("ivan");
    expect(await ids()).toHaveLength(6);
    expect(await ids()).toEqual(
      expect.arrayContaining([olgas.id, left.id, early.id]),
    );
    for (let n = 0; n < 4; n++) await make();
    expect(await ids()).not.toContain(left.id);
    expect(await ids()).toContain(olgas.id);
  });

  describe("a copy whose files are not those the manifest names", () => {
    it("is kept and marked", async () => {
      expect((await keep()).incomplete).toBeUndefined();
      // A sync that broke off, or two at once.
      await store.put(COOKIES, "sunday");
      const { id } = await keep();
      expect((await listed())[0]).toMatchObject({ id, incomplete: true });
      await store.delete(COOKIES);
      expect((await keep()).incomplete).toBe(true);
    });

    it("never passes for the one that has them", async () => {
      const id = await tuesday();
      await restore(id);
      await store.put(COOKIES, "sunday");
      const { before } = await restore(id);
      expect(before).toMatchObject({ kind: "before", incomplete: true });
      expect(await live()).toBe("monday");
    });
  });

  describe("an upload from before a restore", () => {
    const upload = (key: string, linkedAt: number, body = "late") =>
      store.put(
        key,
        Readable.from([Buffer.from(body)]),
        undefined,
        undefined,
        (file) => points.admit(key, linkedAt, () => readFile(file, "utf8")),
      );
    const refused = { response: { code: "PROFILE_RESTORED" } };

    it("is refused by the age of its link", async () => {
      const id = await tuesday();
      const linkedAt = await points.settled(COOKIES);
      expect(linkedAt).toBe(0);
      await upload(COOKIES, linkedAt, "a later day");
      await restore(id);
      await expect(upload(COOKIES, linkedAt)).rejects.toMatchObject(refused);
      await expect(upload(MANIFEST, linkedAt, "{}")).rejects.toMatchObject(
        refused,
      );
      expect(await live()).toBe("monday");
      // The rest of the profile's record is no part of a version.
      await upload(`${ROOT}metadata.json`, linkedAt);

      const now = await points.settled(COOKIES);
      points = start();
      expect(await points.settled(COOKIES)).toBe(now);
      await expect(upload(COOKIES, linkedAt)).rejects.toMatchObject(refused);
      await upload(COOKIES, now);
      expect(await live()).toBe("late");
    });

    it("either lands before what is there is kept, or not at all", async () => {
      const id = await tuesday();
      const late = `${ROOT}files/late`;
      const uploads = Array.from({ length: 20 }, (_, n) =>
        upload(`${late}${n}`, 0).then(
          () => n,
          () => null,
        ),
      );
      const { before } = await restore(id);
      const landed = (await Promise.all(uploads)).filter((n) => n !== null);
      expect(await store.listAll(late)).toEqual([]);
      for (const n of landed) {
        const copy = `snapshots/${ROOT}${before?.id}/files/late${n}`;
        expect(await store.head(copy)).not.toBeNull();
      }
    });

    it("is refused as a manifest that names another restore", async () => {
      const id = await tuesday();
      await restore(id);
      const now = await points.settled(MANIFEST);
      const names = (restoredAt?: number) =>
        upload(MANIFEST, now, manifestOf({}, { restoredAt }));
      await expect(names(now - 1)).rejects.toMatchObject(refused);
      await names(now);
      // An earlier app does not know of restores, and goes on working.
      await names();
      await names(now - 1);
    });
  });

  describe("passwords", () => {
    const sealed = (day: string, salt: object) =>
      publish(day, {
        "profile/.donut-pw-verify": `mark ${day}`,
        ".donut-pw-salt": JSON.stringify(salt),
      });
    const said = async () =>
      (await listed()).map(({ needsPassword, otherPassword }) => [
        needsPassword,
        otherPassword ?? false,
      ]);

    it("says which versions need one, and which the one from then", async () => {
      await keep();
      await sealed("first", { salt: "one", set_at: 1 });
      const { id } = await keep();
      expect(await said()).toEqual([
        [true, false],
        [false, false],
      ]);
      await sealed("second", { salt: "two", set_at: 2 });
      await keep();
      expect(await said()).toEqual([
        [true, false],
        [true, true],
        [false, false],
      ]);
      // Records of an earlier server say nothing: their files do.
      const record = `snapshots/${ROOT}${id}/snapshot.json`;
      const { content, seal, ...early } = JSON.parse(
        (await read(record)) ?? "",
      );
      expect([content, seal]).toEqual([expect.any(String), expect.anything()]);
      await store.put(record, JSON.stringify(early));
      expect((await said())[1]).toEqual([true, true]);
      expect(Object.keys((await listed())[0])).not.toContain("content");
    });

    it("does not call one set again on another device another one", async () => {
      await sealed("a", { salt: "one", set_at: 1 });
      await keep();
      await sealed("b", { salt: "one" });
      expect(await said()).toEqual([[true, false]]);
    });

    it("asks before it takes the password off, and changes nothing if not", async () => {
      const { id: open } = await keep();
      await sealed("first", { salt: "one" });
      const { id: closed } = await keep();
      let asked = 0;
      let mayTakeOff = false;
      const asker = {
        mayChangePassword: async () => {
          asked++;
          if (!mayTakeOff) throw new Error("not for them");
        },
      };
      await expect(points.restore("", ROOT, open, asker)).rejects.toThrow(
        "not for them",
      );
      expect(await live()).toBe("first");
      await points.restore("", ROOT, closed, asker);
      expect(asked).toBe(1);
      mayTakeOff = true;
      await points.restore("", ROOT, open, asker);
      expect(await live()).toBe("monday");
      // Nothing to take off any more.
      await points.restore("", ROOT, open, asker);
      expect(asked).toBe(2);
    });

    it("asks before it brings an earlier password back", async () => {
      await sealed("first", { salt: "one", set_at: 1 });
      const { id: earlier } = await keep();
      await sealed("second", { salt: "two", set_at: 2 });
      const { id: present } = await keep();
      await sealed("third", { salt: "two" });
      const asker = {
        mayChangePassword: async () => {
          throw new Error("not for them");
        },
      };
      await expect(points.restore("", ROOT, earlier, asker)).rejects.toThrow(
        "not for them",
      );
      expect(await live()).toBe("third");
      await points.restore("", ROOT, present, asker);
      expect(await live()).toBe("second");
      await points.restore("", ROOT, earlier);
      expect(await live()).toBe("first");
    });
  });

  it("takes on the disk only what changed since", async () => {
    await store.put(`${ROOT}files/big`, "x".repeat(1024 * 1024));
    for (let n = 0; n < 4; n++) await keep();
    const taken = await usage(join(dir, "objects"));
    expect(taken).toBeLessThan(1.5 * 1024 * 1024);
  });

  it("leaves with its profile, also one being made just then", async () => {
    await keep();
    const making = keep();
    const removed = points.leave("", ROOT, async () => {
      await store.delete(MANIFEST);
      await store.delete(COOKIES);
      return "files";
    });
    await expect(keep()).rejects.toMatchObject({
      response: { code: "SNAPSHOT_NOTHING_TO_KEEP" },
    });
    await making;
    expect(await removed).toBe("files");
    expect(await kept()).toEqual([]);
  });
});
