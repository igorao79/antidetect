import { restoreBackup, writeBackup } from "./backup.js";
import { dataDir, inviteLink } from "./workspace/server-config.js";
import { WorkspaceStore } from "./workspace/workspace.store.js";

const USAGE = `Usage: node dist/cli <command>
  owner-link     print a new owner invite link while the server has no owner
  backup         write everything the server keeps to stdout, as a tar archive
  restore        put such an archive, read from stdin, in place of the data;
                 stop the server first
  new-database   start with no members, keeping the shared profiles`;

/**
 * Print a fresh owner invite link while the server has no owner (the one in
 * the startup log expired or was lost).
 */
function ownerLink(allowNew: boolean): number {
  const store = new WorkspaceStore(dataDir(), { allowNew });
  try {
    if (store.hasOwner()) {
      console.error(
        "This server already has an owner. The owner invites everyone else from the Server page in Owl.",
      );
      return 1;
    }
    const invite = store.createInvite("owner", null);
    console.log(inviteLink(invite.code));
    return 0;
  } finally {
    store.close();
  }
}

async function backup(): Promise<number> {
  if (process.stdout.isTTY) {
    console.error("Send the archive to a file: ... backup > owl-backup.tar");
    return 2;
  }
  await writeBackup(dataDir(), process.stdout);
  return 0;
}

async function restore(): Promise<number> {
  if (process.stdin.isTTY) {
    console.error("Give the archive: ... restore < owl-backup.tar");
    return 2;
  }
  const replaced = await restoreBackup(dataDir(), process.stdin);
  console.log("Restored. Start the server again.");
  if (replaced) console.log(`What was there before is in ${replaced}`);
  return 0;
}

async function main(): Promise<number> {
  process.umask(0o077);
  const [command] = process.argv.slice(2);
  switch (command) {
    case "owner-link":
      return ownerLink(false);
    case "new-database":
      return ownerLink(true);
    case "backup":
      return backup();
    case "restore":
      return restore();
    default:
      console.error(USAGE);
      return 2;
  }
}

main().then(
  (code) => {
    process.exitCode = code;
  },
  (error: unknown) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  },
);
