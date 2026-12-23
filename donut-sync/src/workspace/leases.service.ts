import { randomBytes } from "node:crypto";
import { Injectable } from "@nestjs/common";
import { WorkspaceService } from "./workspace.service.js";
import type { LeaseRecord } from "./workspace.store.js";

export interface LeaseDevice {
  id: string;
  name: string | null;
}

export interface LeaseHolder {
  deviceId: string;
  deviceName: string | null;
}

export type Acquired =
  | { granted: true; token: string; expiresAt: string }
  | {
      granted: false;
      holder: LeaseHolder;
      expiresAt: string;
      sameAccount: boolean;
    };

export type Renewed =
  | { renewed: true; token: string; expiresAt: string }
  | { renewed: false; holder?: LeaseHolder; expiresAt?: string };

export interface HeldLease {
  held: true;
  holder: LeaseHolder;
  expiresAt: string;
  sameAccount: boolean;
}

export type LeaseStatus = { held: false } | HeldLease;

function holderOf(lease: LeaseRecord): LeaseHolder {
  return { deviceId: lease.deviceId, deviceName: lease.deviceName };
}

function iso(ms: number): string {
  return new Date(ms).toISOString();
}

/**
 * Which device may run a synced profile: one at a time, so a browser never
 * starts from cookies another device is rotating. A member lock
 * (`LocksService`) keeps teammates apart; this also keeps one member's two
 * computers apart, and a lease is what makes the app fetch the newest copy
 * before it launches. Kept in the database: a running session that found its
 * lease gone after a server restart would be treated as taken over.
 *
 * The protocol is that of upstream's server, which the app speaks.
 */
@Injectable()
export class LeasesService {
  constructor(private readonly workspace: WorkspaceService) {}

  private live(root: string): LeaseRecord | null {
    const lease = this.workspace.store.lease(root);
    return lease && lease.expiresAt > Date.now() ? lease : null;
  }

  /**
   * Take the lease. The device that holds it gets it again; `force` takes it
   * from another device of the same account.
   */
  acquire(
    root: string,
    device: LeaseDevice,
    ttlMs: number,
    force: boolean,
    account: string | null,
  ): Acquired {
    const held = this.live(root);
    const sameAccount = held?.account === account;
    // Another account never gets a held lease. A device id is no secret, so
    // naming the holder's does not make a caller the holder.
    if (held && (!sameAccount || (held.deviceId !== device.id && !force))) {
      return {
        granted: false,
        holder: holderOf(held),
        expiresAt: iso(held.expiresAt),
        sameAccount,
      };
    }
    const lease: LeaseRecord = {
      token: randomBytes(16).toString("hex"),
      deviceId: device.id,
      deviceName: device.name,
      account,
      expiresAt: Date.now() + ttlMs,
    };
    this.workspace.store.saveLease(root, lease);
    return {
      granted: true,
      token: lease.token,
      expiresAt: iso(lease.expiresAt),
    };
  }

  /** Extend a lease. One that ran out is renewed while nobody took it. */
  renew(root: string, token: string, ttlMs: number): Renewed {
    const lease = this.workspace.store.lease(root);
    if (lease?.token === token) {
      const expiresAt = Date.now() + ttlMs;
      this.workspace.store.saveLease(root, { ...lease, expiresAt });
      return { renewed: true, token, expiresAt: iso(expiresAt) };
    }
    const held = this.live(root);
    if (!held) return { renewed: false };
    return {
      renewed: false,
      holder: holderOf(held),
      expiresAt: iso(held.expiresAt),
    };
  }

  /** Give the lease up. A token that no longer holds it changes nothing. */
  release(root: string, token: string): boolean {
    if (this.workspace.store.lease(root)?.token !== token) return false;
    this.workspace.store.deleteLease(root);
    return true;
  }

  status(root: string, account: string | null): LeaseStatus {
    const held = this.live(root);
    if (!held) return { held: false };
    return {
      held: true,
      holder: holderOf(held),
      expiresAt: iso(held.expiresAt),
      sameAccount: held.account === account,
    };
  }

  /** The lease on a profile, unless `token` is the one that holds it. */
  heldByAnother(
    root: string,
    token: unknown,
    account: string | null,
  ): Omit<HeldLease, "held"> | null {
    if (token !== undefined && this.live(root)?.token === token) return null;
    const status = this.status(root, account);
    if (!status.held) return null;
    const { held: _, ...lease } = status;
    return lease;
  }
}
