import {
  Body,
  Controller,
  HttpCode,
  Post,
  Req,
  UseGuards,
} from "@nestjs/common";
import type { Request } from "express";
import { AuthGuard } from "../auth/auth.guard.js";
import type { UserContext } from "../auth/user-context.interface.js";
import { pointIdOf, profileRootOf } from "./restore-points.js";
import { SyncService } from "./sync.service.js";

interface RestorePointRequest {
  profileRoot?: unknown;
  kind?: unknown;
  id?: unknown;
}

/** Restore points of the caller's profiles. Whoever may write a profile's
 * files may keep, restore and remove copies of them. */
@Controller("v1/objects/snapshots")
@UseGuards(AuthGuard)
export class RestorePointsController {
  constructor(private readonly sync: SyncService) {}

  private scope(req: Request): string {
    const { user } = req as unknown as { user: UserContext };
    return this.sync.scopeOf(user);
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
      body.kind === "auto" ? "auto" : "manual",
    );
  }

  @Post("delete")
  @HttpCode(200)
  async remove(@Body() body: RestorePointRequest, @Req() req: Request) {
    await this.sync.restorePoints.remove(
      this.scope(req),
      profileRootOf(body?.profileRoot),
      pointIdOf(body.id),
    );
    return { deleted: true };
  }

  @Post("restore-files")
  @HttpCode(200)
  restore(@Body() body: RestorePointRequest, @Req() req: Request) {
    return this.sync.restorePoints.restore(
      this.scope(req),
      profileRootOf(body?.profileRoot),
      pointIdOf(body.id),
    );
  }
}
