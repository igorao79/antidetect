import {
  BadRequestException,
  Body,
  ConflictException,
  Controller,
  HttpCode,
  Post,
  Req,
  UseGuards,
} from "@nestjs/common";
import type { Request } from "express";
import { AuthGuard } from "../auth/auth.guard.js";
import type { UserContext } from "../auth/user-context.interface.js";
import { LeasesService } from "./leases.service.js";

// Bounded segments: the root is stored as a key.
const PROFILE_ROOT =
  /^((users|teams)\/[^/]{1,128}\/)?profiles\/[\w-]{1,128}\/$/;
const DEVICE_ID = /^[\w-]{1,128}$/;
const MAX_DEVICE_NAME = 64;
const MAX_TOKEN = 64;
const MIN_TTL_SECS = 90;
const MAX_TTL_SECS = 300;
const DEFAULT_TTL_SECS = 120;

type Fields = Record<string, unknown>;

function invalid(): BadRequestException {
  return new BadRequestException({ code: "LEASE_INVALID" });
}

function userOf(req: Request): UserContext {
  return (req as unknown as Record<string, unknown>).user as UserContext;
}

/** The profile's root in the caller's namespace, as synced objects are keyed. */
function rootOf(body: Fields, ctx: UserContext): string {
  const root = body?.profileRoot;
  if (typeof root !== "string" || !PROFILE_ROOT.test(root)) throw invalid();
  return ctx.mode === "self-hosted" ? root : `${ctx.prefix}${root}`;
}

function deviceIdOf(body: Fields): string {
  const id = body.deviceId;
  if (typeof id !== "string" || !DEVICE_ID.test(id)) throw invalid();
  return id;
}

/** A readable name without control characters. */
function deviceNameOf(body: Fields): string | null {
  if (typeof body.deviceName !== "string") return null;
  const name = body.deviceName
    .replace(/\p{Cc}/gu, "")
    .slice(0, MAX_DEVICE_NAME)
    .trim();
  return name || null;
}

/** The requested lifetime, bounded; the default when none is given. */
function ttlMsOf(body: Fields): number {
  const secs = body.ttlSeconds ?? DEFAULT_TTL_SECS;
  if (typeof secs !== "number" || !(secs > 0)) throw invalid();
  return Math.min(Math.max(secs, MIN_TTL_SECS), MAX_TTL_SECS) * 1000;
}

function tokenOf(body: Fields): string {
  const token = body.token;
  if (typeof token !== "string" || !token || token.length > MAX_TOKEN) {
    throw invalid();
  }
  return token;
}

/** The routes the app takes a synced profile's lease through. */
@Controller("v1/locks")
@UseGuards(AuthGuard)
export class LeasesController {
  constructor(private readonly leases: LeasesService) {}

  @Post("acquire")
  @HttpCode(200)
  acquire(@Body() body: Fields, @Req() req: Request) {
    const ctx = userOf(req);
    const result = this.leases.acquire(
      rootOf(body, ctx),
      { id: deviceIdOf(body), name: deviceNameOf(body) },
      ttlMsOf(body),
      body.force === true,
      ctx.sub ?? null,
    );
    if (!result.granted) {
      const { granted: _, ...held } = result;
      throw new ConflictException({ code: "PROFILE_LEASE_HELD", ...held });
    }
    return { token: result.token, expiresAt: result.expiresAt };
  }

  @Post("renew")
  @HttpCode(200)
  renew(@Body() body: Fields, @Req() req: Request) {
    const result = this.leases.renew(
      rootOf(body, userOf(req)),
      tokenOf(body),
      ttlMsOf(body),
    );
    if (!result.renewed) {
      const { renewed: _, ...holder } = result;
      throw new ConflictException({ code: "PROFILE_LEASE_LOST", ...holder });
    }
    return { token: result.token, expiresAt: result.expiresAt };
  }

  @Post("release")
  @HttpCode(200)
  release(@Body() body: Fields, @Req() req: Request) {
    const root = rootOf(body, userOf(req));
    return { released: this.leases.release(root, tokenOf(body)) };
  }

  @Post("status")
  @HttpCode(200)
  status(@Body() body: Fields, @Req() req: Request) {
    const ctx = userOf(req);
    return this.leases.status(rootOf(body, ctx), ctx.sub ?? null);
  }
}
