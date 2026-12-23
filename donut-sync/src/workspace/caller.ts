import { ForbiddenException } from "@nestjs/common";
import type { Request } from "express";
import type { UserContext } from "../auth/user-context.interface.js";
import type { Actor } from "./activity.table.js";

export function userOf(req: Request): UserContext {
  return (req as unknown as Record<string, unknown>).user as UserContext;
}

export function requireOwner(ctx: UserContext): void {
  if (ctx.role !== "owner") {
    throw new ForbiddenException("Only the owner of the server can do this");
  }
}

/** Who the locks and the journal say this is. The server's own SYNC_TOKEN is
 * no member and has no name. */
export function actorOf(ctx: UserContext): Actor {
  return {
    id: ctx.sub ?? "sync-token",
    name: ctx.name ?? "Owner",
    kind: ctx.apiKey ? "api" : "member",
  };
}
