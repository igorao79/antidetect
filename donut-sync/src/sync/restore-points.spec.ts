import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  CopyObjectCommand,
  DeleteObjectsCommand,
  type S3Client,
} from "@aws-sdk/client-s3";
import { DiskObjectStore } from "../storage/disk-object-store.js";
import { DiskS3Client } from "../storage/disk-s3-client.js";
import { RestorePoints } from "./restore-points.js";

const ROOT = "profiles/p1/";
const COOKIES = `${ROOT}files/Default/Cookies`;

describe("restore points", () => {
  let dir: string;
  let store: DiskObjectStore;
  let points: RestorePoints;
  /** Fails the storage command it answers true for. */
  let breaks: (command: unknown) => boolean;

  beforeEach(async () => {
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
    points = new RestorePoints(s3, "b");
    await store.ensureReady();
    await store.put(`${ROOT}manifest.json`, "{}");
    await store.put(COOKIES, "monday");
  });
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  const keep = () => points.create("", ROOT, "manual");
  const ids = async () => (await points.list("", ROOT)).map(({ id }) => id);
  const live = async () => (await store.head(COOKIES))?.size;
  const kept = async () =>
    (await store.listAll("snapshots/")).map(({ key }) => key);

  it("can bring back the oldest one listed", async () => {
    const oldest = await keep();
    await store.put(COOKIES, "a later day");
    await keep();
    await keep();
    expect(await ids()).toContain(oldest.id);

    // Before a restore the app keeps what is there now, as a fourth point.
    const safety = await keep();
    await points.restore("", ROOT, oldest.id);
    expect(await live()).toBe("monday".length);
    const listed = await ids();
    expect(listed).toHaveLength(3);
    expect(listed[0]).toBe(safety.id);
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
    await store.put(COOKIES, "a later day");
    await store.delete(`snapshots/${COOKIES.replace("p1/", `p1/${id}/`)}`);
    await expect(points.restore("", ROOT, id)).rejects.toMatchObject({
      response: { code: "SNAPSHOT_NOT_FOUND" },
    });
    expect(await live()).toBe("a later day".length);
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
});
