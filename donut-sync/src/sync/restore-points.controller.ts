import {
  Body,
  ConflictException,
  Controller,
  ForbiddenException,
  HttpCode,
  Post,
  Req,
  UseGuards,
} from "@nestjs/common";
import type { Request } from "express";
import { AuthGuard } from "../auth/auth.guard.js";
import type { UserContext } from "../auth/user-context.interface.js";
import { LeasesService } from "../workspace/leases.service.js";
import { LocksService } from "../workspace/locks.service.js";
import { kindOf, pointIdOf, profileRootOf } from "./restore-point-record.js";
import { memberOf, profileIdOf, SyncService } from "./sync.service.js";

interface RestorePointRequest {
  profileRoot?: unknown;
  kind?: unknown;
  id?: unknown;
  /** With `create`: a point that must outlive the new one. */
  keep?: unknown;
  /** With `restore-files`: the lease the caller holds on the profile. */
  leaseToken?: unknown;
}

/** Restore points of the caller's profiles. Whoever may write a profile's
 * files may keep and restore copies of them; one is removed by whoever may
 * take the profile off the server. */
@Controller("v1/objects/snapshots")
@UseGuards(AuthGuard)
export class RestorePointsController {
  constructor(
    private readonly sync: SyncService,
    private readonly locks: LocksService,
    private readonly leases: LeasesService,
  ) {}

  private user(req: Request): UserContext {
    return (req as unknown as { user: UserContext }).user;
  }

  private scope(req: Request): string {
    return this.sync.scopeOf(this.user(req));
  }

  /** A password is set for everyone. Who may take the profile off the server
   * may take it off too, or go back to an earlier one, and nobody else. */
  private async mayChangePassword(req: Request, root: string): Promise<void> {
    try {
      await this.sync.assertMayUnshare(this.user(req), profileIdOf(root));
    } catch (error) {
      if (!(error instanceof ForbiddenException)) throw error;
      throw new ForbiddenException({ code: "SNAPSHOT_TAKES_PASSWORD_OFF" });
    }
  }

  /** A profile somebody has open is not replaced under them: their session
   * would come back over the restored files. */
  private refuseWhileOpen(req: Request, root: string, token: unknown): void {
    const { sub } = this.user(req);
    const profileId = profileIdOf(root);
    const lock = this.locks.list().find((held) => held.profileId === profileId);
    // The server's own SYNC_TOKEN has no member id, but locks too.
    if (lock && lock.lockedBy !== (sub ?? "sync-token")) {
      const { lockedBy, lockedByEmail } = lock;
      throw new ConflictException({
        code: "PROFILE_LOCKED_BY_MEMBER",
        lockedBy,
        lockedByEmail,
      });
    }
    const lease = this.leases.heldByAnother(
      `${this.scope(req)}${root}`,
      token,
      sub ?? null,
    );
    if (lease) {
      throw new ConflictException({ code: "PROFILE_LEASE_HELD", ...lease });
    }
  }

  @Post("list")
  @HttpCode(200)
  async list(@Body() body: RestorePointRequest, @Req() req: Request) {
    const root = profileRootOf(body?.profileRoot);
    return {
      snapshots: await this.sync.restorePoints.list(this.scope(req), root),
    };
  }

  @Post("create")
  @HttpCode(200)
  create(@Body() body: RestorePointRequest, @Req() req: Request) {
    return this.sync.restorePoints.create(
      this.scope(req),
      profileRootOf(body?.profileRoot),
      kindOf(body.kind),
      body.keep === undefined ? undefined : pointIdOf(body.keep),
      memberOf(this.user(req)),
    );
  }

  @Post("delete")
  @HttpCode(200)
  async remove(@Body() body: RestorePointRequest, @Req() req: Request) {
    const root = profileRootOf(body?.profileRoot);
    const id = pointIdOf(body.id);
    await this.sync.assertMayUnshare(this.user(req), profileIdOf(root));
    await this.sync.restorePoints.remove(this.scope(req), root, id);
    this.sync.activity.restorePoint(req, "profile.point_delete", body);
    return { deleted: true };
  }

  @Post("restore-files")
  @HttpCode(200)
  async restore(@Body() body: RestorePointRequest, @Req() req: Request) {
    const root = profileRootOf(body?.profileRoot);
    const id = pointIdOf(body.id);
    this.refuseWhileOpen(req, root, body.leaseToken);
    const done = await this.sync.restorePoints.restore(
      this.scope(req),
      root,
      id,
      {
        by: memberOf(this.user(req)),
        mayChangePassword: () => this.mayChangePassword(req, root),
      },
    );
    this.sync.announceRestored(this.user(req), root);
    this.sync.activity.restorePoint(req, "profile.point_restore", body);
    return done;
  }
}
