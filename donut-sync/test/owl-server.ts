import { mkdtempSync, rmSync } from "node:fs";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ConfigModule } from "@nestjs/config";
import type { NestExpressApplication } from "@nestjs/platform-express";
import { Test } from "@nestjs/testing";
import { AppController } from "./../src/app.controller.js";
import { AppService } from "./../src/app.service.js";
import {
  configureBodyParsing,
  configureConnections,
  stopGracefully,
} from "./../src/http-setup.js";
import type { DiskObjectStore } from "./../src/storage/disk-object-store.js";
import { SyncModule } from "./../src/sync/sync.module.js";
import { SyncService } from "./../src/sync/sync.service.js";
import { WorkspaceService } from "./../src/workspace/workspace.service.js";
import type { WorkspaceStore } from "./../src/workspace/workspace.store.js";

export interface Answer {
  status: number;
  body: Record<string, unknown>;
}

export interface Person {
  id: string;
  token: string;
}

/** A running server for one spec: members by invite, objects on its own disk. */
export interface OwlServer {
  base: string;
  dataDir: string;
  store: WorkspaceStore;
  /** The files on its disk. */
  readonly objects: DiskObjectStore;
  owner: Person;
  call(
    method: string,
    path: string,
    token?: string,
    body?: unknown,
    headers?: Record<string, string>,
  ): Promise<Answer>;
  /** A new member. Joins through the store: `/v1/join` is rate limited. */
  member(name: string): Person;
  /** Put an object the way the app does: presign, then PUT. */
  upload(token: string, key: string, body: string): Promise<number>;
  exists(key: string): Promise<boolean>;
  /** Every route the server answers, as `METHOD /path/:param`. */
  routes(): Route[];
  /** Stop the way a signal does; `close` still has to follow. */
  stop(within?: number): Promise<void>;
  close(): Promise<void>;
}

export interface Route {
  name: string;
  serves(method: string, path: string): boolean;
}

/** The part of Express's router a spec reads. */
interface RouterLayer {
  route?: { path: string; methods: Record<string, boolean> };
  match(path: string): boolean;
}

const CLEARED = ["SYNC_TOKEN", "SYNC_JWT_PUBLIC_KEY", "S3_ENDPOINT"];

export async function startOwlServer(
  env: Record<string, string> = {},
): Promise<OwlServer> {
  const saved = { ...process.env };
  const dataDir = mkdtempSync(join(tmpdir(), "owl-e2e-"));
  for (const name of [...CLEARED, "PUBLIC_URL"]) delete process.env[name];
  Object.assign(process.env, {
    STORAGE: "disk",
    DATA_DIR: dataDir,
    WORKSPACE_NAME: "Team",
    ...env,
  });

  const module = await Test.createTestingModule({
    imports: [ConfigModule.forRoot({ isGlobal: true }), SyncModule],
    controllers: [AppController],
    providers: [AppService],
  }).compile();
  const app = module.createNestApplication<NestExpressApplication>({
    bodyParser: false,
    logger: false,
  });
  configureBodyParsing(app);
  configureConnections(app);
  await app.listen(0, "127.0.0.1");
  const { port } = (app.getHttpServer() as Server).address() as AddressInfo;
  const base = `http://127.0.0.1:${port}`;
  process.env.PUBLIC_URL = base;

  let stopped = false;
  const store = app.get(WorkspaceService).store;
  const admit = (role: "owner" | "member", name: string): Person => {
    const joined = store.join(store.createInvite(role, null).code, name);
    if (!joined) throw new Error(`${name} could not join`);
    return { id: joined.member.id, token: joined.token };
  };
  const owner = admit("owner", "Ivan");

  const call: OwlServer["call"] = async (
    method,
    path,
    token,
    body,
    headers = {},
  ) => {
    const response = await fetch(`${base}${path}`, {
      method,
      headers: {
        ...(token ? { authorization: `Bearer ${token}` } : {}),
        ...(body === undefined ? {} : { "content-type": "application/json" }),
        ...headers,
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await response.text();
    let parsed: Record<string, unknown> = {};
    try {
      parsed = JSON.parse(text) as Record<string, unknown>;
    } catch {
      parsed = text ? { text } : {};
    }
    return { status: response.status, body: parsed };
  };

  return {
    base,
    dataDir,
    store,
    get objects() {
      const { disk } = app.get(SyncService);
      if (!disk) throw new Error("This server keeps no files on disk");
      return disk.store;
    },
    owner,
    call,
    member: (name) => admit("member", name),
    async upload(token, key, body) {
      const signed = await call("POST", "/v1/objects/presign-upload", token, {
        key,
      });
      if (signed.status !== 200) return signed.status;
      return (await fetch(signed.body.url as string, { method: "PUT", body }))
        .status;
    },
    async exists(key) {
      const stat = await call("POST", "/v1/objects/stat", owner.token, { key });
      return stat.body.exists === true;
    },
    routes() {
      const { router } = app.getHttpAdapter().getInstance() as unknown as {
        router: { stack: RouterLayer[] };
      };
      return router.stack.flatMap((layer) =>
        Object.keys(layer.route?.methods ?? {}).map((method) => ({
          name: `${method.toUpperCase()} ${layer.route?.path}`,
          serves: (asked: string, path: string) =>
            asked.toLowerCase() === method && layer.match(path),
        })),
      );
    },
    stop(within) {
      stopped = true;
      return stopGracefully(app, within);
    },
    async close() {
      if (!stopped) await app.close();
      rmSync(dataDir, { recursive: true, force: true });
      process.env = saved;
    },
  };
}
