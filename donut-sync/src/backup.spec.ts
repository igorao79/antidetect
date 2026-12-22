import {
  createReadStream,
  createWriteStream,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { finished } from "node:stream/promises";
import { restoreBackup, writeBackup } from "./backup.js";
import { DiskObjectStore } from "./storage/disk-object-store.js";
import { WorkspaceStore } from "./workspace/workspace.store.js";

describe("a server's backup", () => {
  let dir: string;
  let server: string;
  let archive: string;

  beforeEach(async () => {
    dir = mkdtempSync(join(tmpdir(), "owl-backup-"));
    server = join(dir, "server");
    archive = join(dir, "owl.tar");
    const store = new WorkspaceStore(server);
    store.join(store.createInvite("owner", null).code, "Ivan");
    store.close();
    writeFileSync(join(server, "blob-secret"), "a".repeat(64));
    const objects = new DiskObjectStore(server);
    await objects.ensureReady();
    await objects.put("profiles/p1/manifest.json", "then", undefined, {
      "updated-at": "5",
    });
  });
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  const save = async () => {
    const output = createWriteStream(archive);
    await writeBackup(server, output);
    output.end();
    await finished(output);
  };
  const members = (directory: string) => {
    const store = new WorkspaceStore(directory);
    const names = store.listMembers().map(({ name }) => name);
    store.close();
    return names;
  };

  it("brings the whole server back on another machine", async () => {
    // Taken while the server runs, with its database open.
    const running = new WorkspaceStore(server);
    await save();
    running.close();
    expect(readdirSync(server).some((n) => n.startsWith("backup-"))).toBe(
      false,
    );
    const other = join(dir, "other");
    expect(await restoreBackup(other, createReadStream(archive))).toBeNull();
    expect(members(other)).toEqual(["Ivan"]);
    expect(readFileSync(join(other, "blob-secret"), "utf8")).toHaveLength(64);
    const objects = new DiskObjectStore(other);
    expect(await objects.head("profiles/p1/manifest.json")).toMatchObject({
      size: 4,
      metadata: { "updated-at": "5" },
    });
  });

  it("lets two run at once and touches nothing it did not make", async () => {
    const stale = join(server, "backup-1700000000000");
    mkdirSync(stale);
    writeFileSync(join(server, "backup-2026.tar"), "the operator's own");
    const sizes = await Promise.all(
      ["one.tar", "two.tar"].map(async (name) => {
        const output = createWriteStream(join(dir, name));
        await writeBackup(server, output);
        output.end();
        await finished(output);
        return restoreBackup(
          join(dir, `from-${name}`),
          createReadStream(join(dir, name)),
        );
      }),
    );
    expect(sizes).toEqual([null, null]);
    expect(members(join(dir, "from-one.tar"))).toEqual(["Ivan"]);
    expect(readdirSync(server).filter((n) => n.startsWith("backup-"))).toEqual([
      "backup-2026.tar",
    ]);
  });

  it("keeps what a restore replaces", async () => {
    await save();
    const objects = new DiskObjectStore(server);
    await objects.put("profiles/p1/manifest.json", "now!!");
    const replaced = await restoreBackup(server, createReadStream(archive));
    const file = join("objects", "profiles", "p1", "manifest.json");
    expect(readFileSync(join(server, file), "utf8")).toBe("then");
    expect(readFileSync(join(replaced as string, file), "utf8")).toBe("now!!");
  });

  it("changes nothing for an archive that is not a server's", async () => {
    writeFileSync(archive, "not an archive");
    await expect(
      restoreBackup(server, createReadStream(archive)),
    ).rejects.toThrow();
    expect(members(server)).toEqual(["Ivan"]);
    expect(readdirSync(server).some((n) => n.includes("restore"))).toBe(false);
  });
});
