import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { LeasesService } from "./leases.service.js";
import type { WorkspaceService } from "./workspace.service.js";
import { WorkspaceStore } from "./workspace.store.js";

const ROOT = "profiles/p1/";
const TTL_MS = 120_000;

describe("LeasesService", () => {
  let directory: string;
  let store: WorkspaceStore;
  let leases: LeasesService;

  const service = () => new LeasesService({ store } as WorkspaceService);
  const take = (device: string, account: string | null, force = false) =>
    leases.acquire(
      ROOT,
      { id: device, name: `Laptop ${device}` },
      TTL_MS,
      force,
      account,
    );
  const token = (device: string, account: string | null, force = false) => {
    const taken = take(device, account, force);
    if (!taken.granted) throw new Error("lease refused");
    return taken.token;
  };

  beforeEach(() => {
    directory = mkdtempSync(join(tmpdir(), "owl-leases-"));
    store = new WorkspaceStore(directory);
    leases = service();
    jest.useFakeTimers();
  });

  afterEach(() => {
    jest.useRealTimers();
    store.close();
    rmSync(directory, { recursive: true, force: true });
  });

  it("gives a profile to one device at a time", () => {
    const first = token("dev-a", "m1");

    expect(take("dev-b", "m1")).toEqual({
      granted: false,
      holder: { deviceId: "dev-a", deviceName: "Laptop dev-a" },
      expiresAt: new Date(Date.now() + TTL_MS).toISOString(),
      sameAccount: true,
    });
    // The same device again, after a crash and a restart.
    expect(token("dev-a", "m1")).not.toEqual(first);
  });

  it("frees a lease that ran out", () => {
    token("dev-a", "m1");

    jest.advanceTimersByTime(TTL_MS);

    expect(take("dev-b", "m2").granted).toBe(true);
  });

  it("renews for the token that holds it, even after it ran out", () => {
    const held = token("dev-a", "m1");
    jest.advanceTimersByTime(TTL_MS * 2);

    expect(leases.renew(ROOT, held, TTL_MS)).toEqual({
      renewed: true,
      token: held,
      expiresAt: new Date(Date.now() + TTL_MS).toISOString(),
    });
    expect(leases.renew(ROOT, "another", TTL_MS)).toMatchObject({
      renewed: false,
      holder: { deviceId: "dev-a" },
    });
  });

  it("is freed only by the token that holds it", () => {
    const held = token("dev-a", "m1");

    expect(leases.release(ROOT, "another")).toBe(false);
    expect(leases.release(ROOT, held)).toBe(true);
    expect(leases.status(ROOT, "m1")).toEqual({ held: false });
    expect(leases.renew(ROOT, held, TTL_MS)).toEqual({ renewed: false });
  });

  it("is taken over only within the same account", () => {
    const first = token("dev-a", "m1");

    expect(take("dev-b", "m2", true)).toMatchObject({
      granted: false,
      sameAccount: false,
    });
    expect(take("dev-b", "m1", true).granted).toBe(true);
    expect(leases.renew(ROOT, first, TTL_MS)).toMatchObject({
      renewed: false,
      holder: { deviceId: "dev-b" },
    });
  });

  it("is not handed to another account that names the holder's device", () => {
    const held = token("dev-a", "m1");

    expect(take("dev-a", "m2").granted).toBe(false);
    expect(take("dev-a", "m2", true).granted).toBe(false);
    expect(leases.renew(ROOT, held, TTL_MS).renewed).toBe(true);
  });

  it("survives a restart of the server, so a running session is not lost", () => {
    const held = token("dev-a", "m1");
    store.close();

    store = new WorkspaceStore(directory);
    leases = service();

    expect(take("dev-b", "m1").granted).toBe(false);
    expect(leases.renew(ROOT, held, TTL_MS).renewed).toBe(true);
  });

  it("drops the leases of a removed member", () => {
    const invite = store.createInvite("member", null);
    const joined = store.join(invite.code, "Petr");
    const id = joined?.member.id ?? "";
    token("dev-a", id);

    store.removeMember(id);

    expect(take("dev-b", "m2").granted).toBe(true);
  });
});
