import {
  Body,
  Controller,
  ForbiddenException,
  Get,
  HttpCode,
  Post,
  Query,
  Req,
  UseGuards,
} from "@nestjs/common";
import type { Request } from "express";
import { AuthGuard } from "../auth/auth.guard.js";
import { activityQuery, reportedEvents } from "./activity.requests.js";
import { ActivityService } from "./activity.service.js";
import { requireOwner, userOf } from "./caller.js";

/** The journal: the owner reads it, the members' apps add their edits. */
@Controller("v1/activity")
@UseGuards(AuthGuard)
export class ActivityController {
  constructor(private readonly activity: ActivityService) {}

  @Get()
  list(@Query() query: Record<string, unknown>, @Req() req: Request) {
    requireOwner(userOf(req));
    return this.activity.page(activityQuery(query));
  }

  @Post()
  @HttpCode(200)
  report(@Body() body: unknown, @Req() req: Request) {
    const ctx = userOf(req);
    if (ctx.mode !== "self-hosted" || !ctx.sub || ctx.apiKey) {
      throw new ForbiddenException("Only members report what they changed");
    }
    return { accepted: this.activity.report(ctx, reportedEvents(body)) };
  }
}
