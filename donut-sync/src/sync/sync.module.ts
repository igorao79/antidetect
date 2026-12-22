import { Module } from "@nestjs/common";
import { AuthGuard } from "../auth/auth.guard.js";
import { BlobController } from "../storage/blob.controller.js";
import { LeasesController } from "../workspace/leases.controller.js";
import { LeasesService } from "../workspace/leases.service.js";
import { LocksService } from "../workspace/locks.service.js";
import {
  JoinController,
  LocksController,
  WorkspaceController,
} from "../workspace/workspace.controller.js";
import { WorkspaceService } from "../workspace/workspace.service.js";
import { InternalController } from "./internal.controller.js";
import { RestorePointsController } from "./restore-points.controller.js";
import { SyncController } from "./sync.controller.js";
import { SyncService } from "./sync.service.js";

@Module({
  controllers: [
    SyncController,
    RestorePointsController,
    InternalController,
    BlobController,
    JoinController,
    WorkspaceController,
    LocksController,
    LeasesController,
  ],
  providers: [
    SyncService,
    AuthGuard,
    WorkspaceService,
    LocksService,
    LeasesService,
  ],
  exports: [SyncService, WorkspaceService],
})
export class SyncModule {}
