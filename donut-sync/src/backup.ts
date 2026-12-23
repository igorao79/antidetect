import { spawn } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  linkSync,
  mkdirSync,
  readdirSync,
  renameSync,
  rmSync,
} from "node:fs";
import { join } from "node:path";
import type { Readable, Writable } from "node:stream";
import { DATABASE_FILE, WorkspaceStore } from "./workspace/workspace.store.js";

/** Everything a server is: the rest of the data directory is temporary. */
const FOLDERS = ["objects", "meta"];
const SECRET = "blob-secret";
/** A backup's working copy, named by when it began. */
const WORKING_COPY = /^backup-(\d{13})$/;
/** No backup takes this long: a copy this old is of one that broke off. */
const STALE_COPY_MS = 24 * 60 * 60 * 1000;
const STATE = [
  DATABASE_FILE,
  `${DATABASE_FILE}-wal`,
  `${DATABASE_FILE}-shm`,
  SECRET,
  ...FOLDERS,
];

/** Run `tar` with this archive stream; rejects when it fails. */
function tar(
  args: string[],
  { input, output }: { input?: Readable; output?: Writable },
): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn("tar", args, {
      stdio: [input ? "pipe" : "ignore", output ? "pipe" : "ignore", "inherit"],
      env: { ...process.env, COPYFILE_DISABLE: "1" },
    });
    child.on("error", reject);
    if (input && child.stdin) {
      // tar stops reading at the archive's end marker and may leave the padding
      // after it unread; its exit code says whether it got what it needed.
      child.stdin.on("error", (error: NodeJS.ErrnoException) => {
        if (error.code !== "EPIPE") reject(error);
      });
      input.pipe(child.stdin);
    }
    if (output) child.stdout?.pipe(output, { end: false });
    child.on("close", (code) =>
      code === 0 ? resolve() : reject(new Error(`tar ended with code ${code}`)),
    );
  });
}

/** The same tree under another name. Files are replaced whole and never
 * written into, so links are a copy that takes no space. */
function linkTree(from: string, to: string): void {
  mkdirSync(to, { recursive: true });
  for (const entry of readdirSync(from, { withFileTypes: true })) {
    const source = join(from, entry.name);
    const target = join(to, entry.name);
    if (entry.isDirectory()) {
      linkTree(source, target);
      continue;
    }
    try {
      linkSync(source, target);
    } catch {
      // Replaced or removed meanwhile, or no links on this disk.
      if (existsSync(source)) copyFileSync(source, target);
    }
  }
}

/** An empty folder of this backup's own; another may run at the same time. */
function newWorkingCopy(directory: string): string {
  for (let stamp = Date.now(); ; stamp++) {
    const copy = join(directory, `backup-${stamp}`);
    try {
      mkdirSync(copy, { mode: 0o700 });
      return copy;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }
}

/** Write the whole server as a tar archive, also while it runs. */
export async function writeBackup(
  directory: string,
  output: Writable,
): Promise<void> {
  if (!existsSync(join(directory, DATABASE_FILE))) {
    throw new Error(`${directory} holds no Owl server`);
  }
  for (const name of readdirSync(directory)) {
    const began = WORKING_COPY.exec(name)?.[1];
    if (began && Date.now() - Number(began) > STALE_COPY_MS) {
      rmSync(join(directory, name), { recursive: true, force: true });
    }
  }
  const copy = newWorkingCopy(directory);
  try {
    const store = new WorkspaceStore(directory);
    try {
      store.copyTo(join(copy, DATABASE_FILE));
    } finally {
      store.close();
    }
    for (const folder of FOLDERS) {
      if (existsSync(join(directory, folder))) {
        linkTree(join(directory, folder), join(copy, folder));
      }
    }
    if (existsSync(join(directory, SECRET))) {
      copyFileSync(join(directory, SECRET), join(copy, SECRET));
    }
    await tar(["-cf", "-", "-C", copy, "."], { output });
  } finally {
    rmSync(copy, { recursive: true, force: true });
  }
}

/**
 * Put an archive of `writeBackup` in place of what a stopped server holds.
 * Returns where the replaced data went, or null when there was none. An
 * archive that is not a server's changes nothing.
 */
export async function restoreBackup(
  directory: string,
  input: Readable,
): Promise<string | null> {
  const stamp = Date.now();
  const unpacked = join(directory, `restore-${stamp}`);
  mkdirSync(unpacked, { recursive: true, mode: 0o700 });
  try {
    await tar(["-xf", "-", "-C", unpacked], { input });
    if (!existsSync(join(unpacked, DATABASE_FILE))) {
      throw new Error("This archive holds no Owl server");
    }
    const store = new WorkspaceStore(unpacked);
    try {
      store.check();
    } finally {
      store.close();
    }
    const replaced = join(directory, `before-restore-${stamp}`);
    const present = STATE.filter((name) => existsSync(join(directory, name)));
    if (present.length > 0) mkdirSync(replaced, { mode: 0o700 });
    for (const name of present) {
      renameSync(join(directory, name), join(replaced, name));
    }
    for (const name of STATE) {
      if (existsSync(join(unpacked, name))) {
        renameSync(join(unpacked, name), join(directory, name));
      }
    }
    return present.length > 0 ? replaced : null;
  } finally {
    rmSync(unpacked, { recursive: true, force: true });
  }
}
