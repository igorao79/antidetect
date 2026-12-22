import type { IncomingMessage, Server } from "node:http";
import type { NestExpressApplication } from "@nestjs/platform-express";
import { SyncService } from "./sync/sync.service.js";

/** A join carries a code and a name, and needs no token. */
const JOIN_BODY_LIMIT = "16kb";
/** A thousand of the longest keys fit in this. */
const JSON_BODY_LIMIT = "4mb";

function isJson(req: IncomingMessage): boolean {
  return /\bjson\b|\+json/i.test(String(req.headers["content-type"] ?? ""));
}

function isJoin(req: IncomingMessage): boolean {
  return /^\/v1\/join\b/i.test(req.url ?? "");
}

/**
 * The body parsing every Owl server runs with. Object transfers under
 * `/v1/blob/` carry arbitrary bytes, JSON-typed or not (an encrypted profile
 * file is not valid JSON), so the JSON parser never reads them; the blob
 * endpoint takes them as they arrive.
 */
export function configureBodyParsing(app: NestExpressApplication): void {
  // biome-ignore lint/correctness/useHookAtTopLevel: NestJS method, not a React hook
  app.useBodyParser("json", {
    limit: JOIN_BODY_LIMIT,
    type: (req: IncomingMessage) => isJoin(req) && isJson(req),
  });
  // biome-ignore lint/correctness/useHookAtTopLevel: NestJS method, not a React hook
  app.useBodyParser("json", {
    limit: JSON_BODY_LIMIT,
    type: (req: IncomingMessage) =>
      !isJoin(req) && !req.url?.startsWith("/v1/blob/") && isJson(req),
  });
  // Caddy and nginx sit on this machine or its Docker network: from there the
  // caller's address is the one they name, from anywhere else it is not.
  app.set("trust proxy", "loopback, linklocal, uniquelocal");
  app.disable("x-powered-by");
}

/** Longer than the 90 s the app keeps an idle connection, so the server never
 * closes one the app is about to use. */
const KEEP_ALIVE_MS = 120_000;
/** A large file over a slow line. Silent uploads end sooner on their own. */
const REQUEST_MS = 60 * 60 * 1000;
/** Docker kills a container ten seconds after asking it to stop. */
const STOP_MS = 8_000;

export function configureConnections(app: NestExpressApplication): void {
  const server = app.getHttpServer() as Server;
  server.keepAliveTimeout = KEEP_ALIVE_MS;
  server.headersTimeout = KEEP_ALIVE_MS + 5_000;
  server.requestTimeout = REQUEST_MS;
}

/** End the event streams, let transfers finish, then close the database. */
export async function stopGracefully(
  app: NestExpressApplication,
  within = STOP_MS,
): Promise<void> {
  const server = app.getHttpServer() as Server;
  app.get(SyncService).endStreams();
  const cut = setTimeout(() => server.closeAllConnections(), within);
  // A connection whose transfer ends now would stay open for the next one.
  const idle = setInterval(() => server.closeIdleConnections(), 50);
  try {
    await app.close();
  } finally {
    clearTimeout(cut);
    clearInterval(idle);
  }
}
