import {
  BadRequestException,
  Body,
  Controller,
  Delete,
  ForbiddenException,
  Get,
  HttpCode,
  HttpException,
  HttpStatus,
  NotFoundException,
  Param,
  Post,
  Query,
  Req,
  UnauthorizedException,
  UseGuards,
} from "@nestjs/common";
import type { Request } from "express";
import { AuthGuard } from "../auth/auth.guard.js";
import type { UserContext } from "../auth/user-context.interface.js";
import { SyncService } from "../sync/sync.service.js";
import { ActivityService } from "./activity.service.js";
import { actorOf, requireOwner, userOf } from "./caller.js";
import { LocksService } from "./locks.service.js";
import { inviteLink, workspaceName } from "./server-config.js";
import { WorkspaceService } from "./workspace.service.js";
import {
  API_KEY_SCOPES,
  type ApiKeyScope,
  MAX_NAME_LENGTH,
} from "./workspace.store.js";

/** A readable name without control characters; empty when there is none. */
function nameOf(value: unknown): string {
  if (typeof value !== "string") return "";
  return value
    .replace(/\p{Cc}/gu, "")
    .trim()
    .slice(0, MAX_NAME_LENGTH);
}

/** What a key may do. Clients from before scopes send none and mean `full`. */
function scopeOf(value: unknown): ApiKeyScope {
  const scope = API_KEY_SCOPES.find((known) => known === (value ?? "full"));
  if (!scope) {
    throw new BadRequestException(
      `scope must be one of ${API_KEY_SCOPES.join(", ")}`,
    );
  }
  return scope;
}

const PROFILE_ID = /^[\w-]{1,128}$/;

function profileIdOf(id: string): string {
  if (!PROFILE_ID.test(id)) throw new BadRequestException("Invalid profile id");
  return id;
}

/** How many join attempts one address may make per window. */
const JOIN_ATTEMPTS = 10;
const JOIN_WINDOW_MS = 60_000;

/** Joining by invite: the one call that needs no token. */
@Controller("v1")
export class JoinController {
  private readonly attempts = new Map<string, number[]>();

  constructor(
    private readonly workspace: WorkspaceService,
    private readonly activity: ActivityService,
  ) {}

  private throttle(address: string): void {
    const now = Date.now();
    const recent = (this.attempts.get(address) ?? []).filter(
      (at) => now - at < JOIN_WINDOW_MS,
    );
    if (recent.length >= JOIN_ATTEMPTS) {
      throw new HttpException(
        "Too many attempts",
        HttpStatus.TOO_MANY_REQUESTS,
      );
    }
    recent.push(now);
    this.attempts.set(address, recent);
    if (this.attempts.size > 10_000) this.attempts.clear();
  }

  @Post("join")
  @HttpCode(200)
  join(@Body() body: { code?: unknown; name?: unknown }, @Req() req: Request) {
    this.throttle(req.ip ?? "unknown");
    const name = nameOf(body?.name);
    if (!name) throw new BadRequestException("name is required");
    const code = typeof body?.code === "string" ? body.code.trim() : "";
    const joined = code ? this.workspace.store.join(code, name) : null;
    if (!joined) {
      throw new UnauthorizedException({ error: "invite_invalid" });
    }
    const { member, token } = joined;
    this.activity.record({
      actor: { id: member.id, name: member.name, kind: "member" },
      action: "member.join",
      target: { type: "member", id: member.id, name: member.name },
    });
    return {
      token,
      member: { id: member.id, name: member.name, role: member.role },
      workspace: { name: workspaceName() },
    };
  }
}

/** Who is on this server, the invites that let someone join, the shared
 * profiles, and the API keys scripts use for all of that. */
@Controller("v1")
@UseGuards(AuthGuard)
export class WorkspaceController {
  constructor(
    private readonly workspace: WorkspaceService,
    private readonly locks: LocksService,
    private readonly sync: SyncService,
    private readonly activity: ActivityService,
  ) {}

  @Get("me")
  me(@Req() req: Request) {
    const ctx = userOf(req);
    return {
      member: {
        id: ctx.sub ?? "sync-token",
        name: ctx.name ?? "Owner",
        role: ctx.role ?? "owner",
      },
      workspace: { name: workspaceName() },
    };
  }

  /** Leave the server: this token stops working at once. */
  @Delete("me")
  @HttpCode(204)
  leave(@Req() req: Request): void {
    const ctx = userOf(req);
    if (!ctx.sub || ctx.apiKey) throw new BadRequestException("Not a member");
    this.remove(ctx.sub, ctx);
  }

  @Get("members")
  members() {
    return { members: this.workspace.store.listMembers() };
  }

  @Delete("members/:id")
  @HttpCode(204)
  removeMember(@Param("id") id: string, @Req() req: Request): void {
    const ctx = userOf(req);
    requireOwner(ctx);
    this.remove(id, ctx);
  }

  private remove(id: string, ctx: UserContext): void {
    const result = this.workspace.store.removeMember(id);
    if (result === "not_found") throw new NotFoundException();
    if (result === "owner") {
      throw new BadRequestException("The owner cannot be removed");
    }
    this.activity.record({
      actor: actorOf(ctx),
      action: id === ctx.sub ? "member.leave" : "member.remove",
      target: { type: "member", id, name: this.workspace.store.memberName(id) },
    });
    this.locks.releaseAllOf(id);
    this.workspace.memberRemoved.next(id);
  }

  @Post("invites")
  @HttpCode(200)
  createInvite(@Req() req: Request) {
    const ctx = userOf(req);
    requireOwner(ctx);
    const invite = this.workspace.store.createInvite("member", ctx.sub ?? null);
    this.activity.record({
      actor: actorOf(ctx),
      action: "member.invite",
      target: { type: "member", id: invite.id },
    });
    return {
      id: invite.id,
      code: invite.code,
      link: inviteLink(invite.code),
      createdAt: invite.createdAt,
      expiresAt: invite.expiresAt,
    };
  }

  @Get("invites")
  invites(@Req() req: Request) {
    requireOwner(userOf(req));
    return {
      invites: this.workspace.store
        .listInvites()
        .map(({ id, createdAt, expiresAt }) => ({ id, createdAt, expiresAt })),
    };
  }

  /** The profiles shared here, who shared them, and who has each one open. */
  @Get("profiles")
  async profiles() {
    const openBy = new Map(
      this.locks.list().map((lock) => [lock.profileId, lock.lockedByEmail]),
    );
    const shared = await this.sync.sharedProfiles();
    return {
      profiles: shared.map(({ id, metadata }) => {
        const m = metadata ?? {};
        const by = m.shared_by as { id?: unknown; name?: unknown } | undefined;
        return {
          id,
          name: typeof m.name === "string" ? m.name : null,
          browser: typeof m.browser === "string" ? m.browser : null,
          tags: Array.isArray(m.tags)
            ? m.tags.filter((tag) => typeof tag === "string")
            : [],
          sharedBy:
            by && typeof by.id === "string" && typeof by.name === "string"
              ? { id: by.id, name: by.name }
              : null,
          updatedAt: typeof m.updated_at === "number" ? m.updated_at : null,
          encrypted: metadata === null,
          openBy: openBy.get(id) ?? null,
        };
      }),
    };
  }

  @Get("api-keys")
  apiKeys(@Req() req: Request) {
    requireOwner(userOf(req));
    return { keys: this.workspace.store.listApiKeys() };
  }

  @Post("api-keys")
  @HttpCode(200)
  createApiKey(
    @Body() body: { name?: unknown; scope?: unknown },
    @Req() req: Request,
  ) {
    const ctx = userOf(req);
    requireOwner(ctx);
    const name = nameOf(body?.name);
    if (!name) throw new BadRequestException("name is required");
    const created = this.workspace.store.createApiKey(
      name,
      ctx.sub ?? null,
      scopeOf(body?.scope),
    );
    this.activity.record({
      actor: actorOf(ctx),
      action: "api_key.create",
      target: { type: "api_key", id: created.id, name },
      detail: { scope: created.scope },
    });
    return created;
  }

  @Delete("api-keys/:id")
  @HttpCode(204)
  revokeApiKey(@Param("id") id: string, @Req() req: Request): void {
    const ctx = userOf(req);
    requireOwner(ctx);
    const { store } = this.workspace;
    const key = store.listApiKeys().find((listed) => listed.id === id);
    if (!key || !store.revokeApiKey(id)) throw new NotFoundException();
    this.activity.record({
      actor: actorOf(ctx),
      action: "api_key.revoke",
      target: { type: "api_key", id, name: key.name },
    });
  }

  @Delete("invites/:id")
  @HttpCode(204)
  revokeInvite(@Param("id") id: string, @Req() req: Request): void {
    const ctx = userOf(req);
    requireOwner(ctx);
    if (!this.workspace.store.revokeInvite(id)) throw new NotFoundException();
    this.activity.record({
      actor: actorOf(ctx),
      action: "invitation.cancel",
      target: { type: "member", id },
    });
  }
}

/** The profile locks, in the protocol the app also speaks with Donut's cloud. */
@Controller("v1/profile-locks")
@UseGuards(AuthGuard)
export class LocksController {
  constructor(private readonly locks: LocksService) {}

  private holder(req: Request): { id: string; name: string } {
    const { id, name } = actorOf(userOf(req));
    return { id, name };
  }

  @Get()
  list() {
    return this.locks.list();
  }

  /** `?for=edit` is an app writing into a stopped profile, `?for=restore` one
   * bringing an earlier version back: nobody opens it. */
  @Post(":id")
  @HttpCode(200)
  acquire(
    @Param("id") profileId: string,
    @Req() req: Request,
    @Query("for") purpose?: string,
  ) {
    const { id, name } = this.holder(req);
    return this.locks.acquire(
      profileIdOf(profileId),
      id,
      name,
      purpose === "edit" || purpose === "restore" ? purpose : undefined,
    );
  }

  @Post(":id/heartbeat")
  @HttpCode(200)
  heartbeat(@Param("id") profileId: string, @Req() req: Request) {
    return { refreshed: this.locks.heartbeat(profileId, this.holder(req).id) };
  }

  /**
   * `?force=1` lets the owner, or the member holding the lock from another
   * machine, drop a lock its app never released. Without it the call is the
   * original holder-only release. `?started=0` says the browser the lock was
   * taken for did not start.
   */
  @Delete(":id")
  @HttpCode(204)
  release(
    @Param("id") profileId: string,
    @Req() req: Request,
    @Query("force") force?: string,
    @Query("started") started?: string,
  ): void {
    const holder = this.holder(req);
    if (force === "1" || force === "true") {
      const outcome = this.locks.forceRelease(
        profileId,
        holder,
        userOf(req).role === "owner",
      );
      if (outcome === null) throw new NotFoundException();
      if (!outcome) {
        throw new ForbiddenException(
          "Only the owner or the holder can release this lock",
        );
      }
      return;
    }
    if (!this.locks.release(profileId, holder.id, started !== "0")) {
      throw new NotFoundException();
    }
  }
}
