import { randomUUID } from "node:crypto";
import {
  CreateBucketCommand,
  DeleteObjectCommand,
  DeleteObjectsCommand,
  GetObjectCommand,
  HeadBucketCommand,
  HeadObjectCommand,
  ListObjectsV2Command,
  PutObjectCommand as PutCmd,
  PutObjectCommand,
  S3Client,
} from "@aws-sdk/client-s3";
import { getSignedUrl } from "@aws-sdk/s3-request-presigner";
import {
  BadRequestException,
  ForbiddenException,
  Injectable,
  Logger,
  type OnModuleInit,
} from "@nestjs/common";
import { ConfigService } from "@nestjs/config";
import {
  interval,
  map,
  merge,
  type Observable,
  Subject,
  takeUntil,
  tap,
} from "rxjs";
import type { UserContext } from "../auth/user-context.interface.js";
import { DiskObjectStore } from "../storage/disk-object-store.js";
import { BlobSigner, DiskS3Client } from "../storage/disk-s3-client.js";
import { ActivityService } from "../workspace/activity.service.js";
import { dataDir, publicUrl, storageMode } from "../workspace/server-config.js";
import { WorkspaceService } from "../workspace/workspace.service.js";
import { diskChanges, MANIFEST_KEY, polledChanges } from "./change-feed.js";
import type {
  DeletePrefixRequestDto,
  DeletePrefixResponseDto,
  DeleteRequestDto,
  DeleteResponseDto,
  ListRequestDto,
  ListResponseDto,
  PresignDownloadBatchRequestDto,
  PresignDownloadBatchResponseDto,
  PresignDownloadRequestDto,
  PresignDownloadResponseDto,
  PresignUploadBatchRequestDto,
  PresignUploadBatchResponseDto,
  PresignUploadRequestDto,
  PresignUploadResponseDto,
  StatRequestDto,
  StatResponseDto,
  SubscribeEventDto,
} from "./dto/sync.dto.js";
import { isRestored, RestorePoints, restoredSince } from "./restore-points.js";

/** Max presigned-URL lifetime. The client requests ~1h; never mint a URL that
 * outlives this, regardless of a (possibly hostile) client-supplied expiresIn. */
const MAX_PRESIGN_EXPIRES_IN = 3600;

/** How much of a profile's name the journal keeps. */
const MAX_PROFILE_NAME = 200;

/** Clamp a client-supplied expiresIn to a sane positive range. */
function clampExpiresIn(requested: number | undefined): number {
  const v = typeof requested === "number" && requested > 0 ? requested : 3600;
  return Math.min(v, MAX_PRESIGN_EXPIRES_IN);
}

/** The profile a key belongs to, for keys under `profiles/<id>/`. */
export function profileIdOf(key: string): string | null {
  const match = /^profiles\/([^/]+)\//.exec(key);
  return match ? match[1] : null;
}

/** The profile a key takes off the server when it is deleted (its record) or
 * written (its deletion mark). */
function unshares(key: string): string | null {
  const match =
    /^profiles\/([^/]+)\/metadata\.json$/.exec(key) ??
    /^tombstones\/profiles\/([^/]+)\.json$/.exec(key);
  return match ? match[1] : null;
}

/** The member a transfer link is given to. Cloud users are not members. */
export function memberOf(ctx: UserContext): string | undefined {
  return ctx.mode === "self-hosted" ? ctx.sub : undefined;
}

/** Only this metadata key is meaningful to sync (LWW conflict resolution).
 * Whitelisting prevents a client from signing arbitrary x-amz-meta-* values. */
function sanitizeMetadata(
  metadata: Record<string, string> | undefined,
): Record<string, string> | undefined {
  if (!metadata) return undefined;
  const out: Record<string, string> = {};
  if (typeof metadata["updated-at"] === "string") {
    out["updated-at"] = metadata["updated-at"];
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

@Injectable()
export class SyncService implements OnModuleInit {
  private readonly logger = new Logger(SyncService.name);
  private s3Client: S3Client;
  // Signs the URLs handed to clients. Same instance as `s3Client` unless
  // `S3_PUBLIC_ENDPOINT` names a different, client-reachable address.
  private presignClient: S3Client;
  private publicEndpoint: string;
  /**
   * Whether an operator chose the public endpoint, or it fell back to the
   * server's own storage address. The fallback is the shape that fails.
   */
  private publicEndpointWasConfigured: boolean;
  private bucket: string;
  // Upper bound on presign batch array length (DoS guard).
  private static readonly MAX_BATCH_ITEMS = 1000;

  private changeSubject = new Subject<SubscribeEventDto>();
  private readonly stopping = new Subject<void>();
  readonly restorePoints: RestorePoints;
  private s3Ready = false;
  private backendInternalUrl: string | undefined;
  private backendInternalKey: string | undefined;
  /** Set when objects are kept on this server's own disk (`STORAGE=disk`). */
  readonly disk: { store: DiskObjectStore; signer: BlobSigner } | null = null;

  constructor(
    private configService: ConfigService,
    private workspace: WorkspaceService,
    readonly activity: ActivityService,
  ) {
    this.backendInternalUrl = this.configService.get<string>(
      "BACKEND_INTERNAL_URL",
    );
    this.backendInternalKey = this.configService.get<string>(
      "BACKEND_INTERNAL_KEY",
    );

    if (storageMode() === "disk") {
      const store = new DiskObjectStore(dataDir());
      this.disk = { store, signer: new BlobSigner(dataDir()) };
      const client = new DiskS3Client(store) as unknown as S3Client;
      this.s3Client = client;
      this.presignClient = client;
      this.bucket = "owl";
      this.restorePoints = new RestorePoints(client, this.bucket, store, (id) =>
        this.workspace.store.isMember(id),
      );
      this.publicEndpoint = publicUrl();
      this.publicEndpointWasConfigured = true;
      return;
    }

    // Fail fast instead of silently falling back to insecure local dev defaults
    // (localhost / minioadmin) — a misconfigured server must not start pointed
    // at an unintended or public-default S3 backend.
    const requireEnv = (name: string): string => {
      const value = this.configService.get<string>(name);
      if (!value) {
        throw new Error(`Required environment variable ${name} is not set`);
      }
      return value;
    };

    const endpoint = requireEnv("S3_ENDPOINT");
    const region = this.configService.get<string>("S3_REGION") || "us-east-1";
    const accessKeyId = requireEnv("S3_ACCESS_KEY_ID");
    const secretAccessKey = requireEnv("S3_SECRET_ACCESS_KEY");
    const forcePathStyle =
      this.configService.get<string>("S3_FORCE_PATH_STYLE") !== "false";

    this.bucket = requireEnv("S3_BUCKET");

    const credentials = { accessKeyId, secretAccessKey };
    this.s3Client = new S3Client({
      endpoint,
      region,
      credentials,
      forcePathStyle,
    });
    this.restorePoints = new RestorePoints(
      this.s3Client,
      this.bucket,
      undefined,
      (id) => this.workspace.store.isMember(id),
    );

    // Presigned URLs are handed to a desktop client on another machine, so they
    // must name a host that client can reach. `S3_ENDPOINT` is often reachable
    // only from the server: the documented compose file points it at
    // `http://minio:9000`, a Docker service name that resolves on the compose
    // network and nowhere else. Signing is bound to the host, so the presign
    // client is a second client pinned to the public address rather than a
    // string rewrite of the signed URL.
    const configuredPublicEndpoint =
      this.configService.get<string>("S3_PUBLIC_ENDPOINT");
    const publicEndpoint = configuredPublicEndpoint || endpoint;
    this.publicEndpoint = publicEndpoint;
    this.publicEndpointWasConfigured = Boolean(configuredPublicEndpoint);
    this.presignClient =
      publicEndpoint === endpoint
        ? this.s3Client
        : new S3Client({
            endpoint: publicEndpoint,
            region,
            credentials,
            forcePathStyle,
          });
  }

  /**
   * A URL a client transfers one object with: an S3 presigned URL, or on disk
   * storage one signed by this server for its `/v1/blob/` endpoint.
   */
  private presign(
    command: PutObjectCommand | GetObjectCommand,
    options: {
      expiresIn: number;
      unhoistableHeaders?: Set<string>;
      member?: string;
      /** For an upload: when its profile was last restored. */
      lastRestore?: number;
    },
  ): Promise<string> {
    if (this.disk) {
      const op = command instanceof GetObjectCommand ? "get" : "put";
      const key = command.input.Key as string;
      const isFenced = options.lastRestore && isRestored(key);
      return Promise.resolve(
        this.disk.signer.url(publicUrl(), op, key, options.expiresIn, {
          m: options.member,
          u: (command.input as PutObjectCommand["input"]).Metadata?.[
            "updated-at"
          ],
          r: isFenced ? String(options.lastRestore) : undefined,
        }),
      );
    }
    const { member: _, lastRestore: __, ...signing } = options;
    return getSignedUrl(this.presignClient, command, signing);
  }

  /**
   * Waits until the profile a key is in is whole, and says when it was last
   * restored. Refuses a sync that goes by what was there before.
   */
  private async settledFor(key: string, stated: unknown): Promise<number> {
    const lastRestore = await this.restorePoints.settled(key);
    if (typeof stated === "number" && stated !== lastRestore) {
      throw restoredSince();
    }
    return lastRestore;
  }

  /**
   * On a server with members, remember who first put a profile there. The
   * one who shared it (or the owner) is the one who may take it off.
   */
  private recordProfileOwner(ctx: UserContext, keys: string[]): void {
    if (ctx.mode !== "self-hosted") return;
    for (const key of keys) {
      const profileId = profileIdOf(key);
      if (profileId) {
        // The server's own SYNC_TOKEN has no member id, but shares too.
        const isNew = this.workspace.store.recordProfileOwner(
          profileId,
          ctx.sub ?? "sync-token",
        );
        if (isNew) this.activity.shared(ctx, profileId);
      }
    }
  }

  /**
   * On a server with members, a profile comes off the server only by the
   * member who shared it or by the owner. So do its restore points.
   */
  async assertMayUnshare(
    ctx: UserContext,
    profileId: string | null,
  ): Promise<void> {
    if (ctx.mode !== "self-hosted" || ctx.role !== "member" || !profileId) {
      return;
    }
    const { store } = this.workspace;
    const sharer = store.profileOwner(profileId);
    if (!sharer || sharer === ctx.sub) return;
    // Earlier servers kept the sharer of a profile that had left them.
    if (await this.holdsAny(`profiles/${profileId}/`)) {
      throw new ForbiddenException(
        "Only the member who shared this profile or the owner can remove it",
      );
    }
    store.forgetProfileOwner(profileId);
  }

  /** Restore points are the server's to write: a member who could put or
   * delete a file in one could take it from the team. */
  private refuseInsideRestorePoints(ctx: UserContext, key: string): void {
    if (ctx.role === "member" && key.startsWith("snapshots/")) {
      throw new ForbiddenException("Restore points are not written directly");
    }
  }

  /** Whether anything is stored under a prefix. */
  private async holdsAny(prefix: string): Promise<boolean> {
    const { Contents } = await this.s3Client.send(
      new ListObjectsV2Command({
        Bucket: this.bucket,
        Prefix: prefix,
        MaxKeys: 1,
      }),
    );
    return Boolean(Contents?.length);
  }

  /**
   * Mark something as deleted. Always before its files go: the other way
   * round, a deletion that breaks off leaves a profile that looks new to the
   * members who still have it, and their apps put it back.
   */
  private async writeTombstone(
    ctx: UserContext,
    key: string,
    body: object,
  ): Promise<void> {
    const scopedKey = this.scopeKey(ctx, key);
    this.validateKeyAccess(ctx, scopedKey);
    await this.s3Client.send(
      new PutObjectCommand({
        Bucket: this.bucket,
        Key: scopedKey,
        Body: JSON.stringify(body),
        ContentType: "application/json",
      }),
    );
  }

  async onModuleInit() {
    this.activity.readNamesWith((id) => this.profileName(id));
    await this.ensureBucketExists();
    await this.disk?.store.clearUnfinished();
    await this.finishRestores();
    this.warnIfPresignEndpointIsServerOnly();
  }

  /** One that cannot be finished must not keep the server from starting: it is
   * tried again before its profile is read or written. */
  private async finishRestores(): Promise<void> {
    try {
      await this.restorePoints.finishInterrupted();
    } catch (error) {
      this.logger.error(`An interrupted restore is not finished: ${error}`);
    }
  }

  /** Tells the caller's devices that a restore replaced a profile's files. */
  announceRestored(ctx: UserContext, root: string): void {
    void this.bumpManifest(ctx, this.scopeKey(ctx, root));
  }

  /**
   * The address clients are sent to for object transfers, for `/readyz` to
   * report when a self-hoster is debugging a failing sync.
   *
   * Withheld in cloud mode: `/readyz` is unauthenticated, and a managed
   * deployment should not publish its storage host to anyone who can reach the
   * probe. Self-hosters own both ends, and the value is the whole point of the
   * diagnostic there.
   */
  getDiagnosticStorageEndpoint(): string | undefined {
    if (this.disk) return publicUrl();
    const isCloud = Boolean(
      this.configService.get<string>("SYNC_JWT_PUBLIC_KEY"),
    );
    return isCloud ? undefined : this.publicEndpoint;
  }

  /**
   * A single-label host (`minio`, `s3`) only resolves inside the container
   * network, so every presigned URL built from it is unreachable for the
   * desktop client even though the server's own S3 calls succeed. That failure
   * shows up as healthy `/health` and `/readyz` with every file transfer
   * failing at connect, which is near-impossible to diagnose from the client.
   * Say it once at boot instead.
   */
  private warnIfPresignEndpointIsServerOnly(): void {
    if (this.disk) return;
    let host: string;
    try {
      host = new URL(this.publicEndpoint).hostname;
    } catch {
      return;
    }

    const isSingleLabel =
      !host.includes(".") && !host.includes(":") && host !== "localhost";

    if (isSingleLabel) {
      this.logger.warn(
        `Storage endpoint '${this.publicEndpoint}' uses the container-only host '${host}'. ` +
          "Presigned URLs built from it cannot be reached by Donut Browser, so every " +
          "transfer will fail while /health and /readyz stay green. Set S3_PUBLIC_ENDPOINT " +
          "to an address your devices can reach (and publish that port).",
      );
      return;
    }

    // A dotted host proves nothing. With `S3_PUBLIC_ENDPOINT` unset, clients are
    // handed whatever address this server uses for storage itself, and a
    // reachable-looking name such as `storage.internal`, or a private address on
    // a network the devices are not on, fails in exactly the same way while
    // saying nothing at all. This server cannot test the endpoint for them,
    // because it does not know where its clients are, so state what it does
    // know and leave the judgement to the operator.
    if (!this.publicEndpointWasConfigured) {
      this.logger.log(
        `S3_PUBLIC_ENDPOINT is not set, so presigned URLs will name '${this.publicEndpoint}', ` +
          "the address this server uses for storage itself. Transfers go straight from each " +
          "device to that address, and this server cannot verify a device can reach it. If " +
          "transfers fail while /health and /readyz stay green, set S3_PUBLIC_ENDPOINT to an " +
          "address your devices can reach and publish that port.",
      );
    }
  }

  private async ensureBucketExists(): Promise<void> {
    try {
      await this.s3Client.send(new HeadBucketCommand({ Bucket: this.bucket }));
      this.s3Ready = true;
    } catch (error: unknown) {
      const isNotFound =
        error &&
        typeof error === "object" &&
        "name" in error &&
        (error.name === "NotFound" ||
          error.name === "NoSuchBucket" ||
          error.name === "404");

      if (isNotFound) {
        try {
          await this.s3Client.send(
            new CreateBucketCommand({ Bucket: this.bucket }),
          );
          this.s3Ready = true;
        } catch (createError: unknown) {
          // BucketAlreadyOwnedByYou means the bucket exists and we own it - this is fine
          const isAlreadyOwned =
            createError &&
            typeof createError === "object" &&
            "name" in createError &&
            createError.name === "BucketAlreadyOwnedByYou";
          if (isAlreadyOwned) {
            this.s3Ready = true;
          } else {
            console.error("Failed to create S3 bucket:", createError);
            throw createError;
          }
        }
      } else {
        console.error("S3 connection failed:", error);
        throw error;
      }
    }
  }

  isReady(): boolean {
    return this.s3Ready;
  }

  async checkS3Connectivity(): Promise<boolean> {
    try {
      await this.disk?.store.assertWritable();
      await this.s3Client.send(new HeadBucketCommand({ Bucket: this.bucket }));
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Scope a key to the user's prefix for cloud mode.
   * Self-hosted mode passes through unchanged.
   */
  private scopeKey(ctx: UserContext, key: string): string {
    if (ctx.mode === "self-hosted") return key;
    return `${ctx.prefix}${key}`;
  }

  databaseReady(): boolean {
    try {
      this.workspace.store.check();
      return true;
    } catch (error) {
      this.logger.error(`The members database cannot be read: ${error}`);
      return false;
    }
  }

  /** The namespace the caller's keys live in. */
  scopeOf(ctx: UserContext): string {
    return this.scopeKey(ctx, "");
  }

  /**
   * Return every scope prefix the given user can write to. For self-hosted
   * that's the bucket root (`""`); for cloud that's the user prefix plus an
   * optional team prefix.
   */
  private scopesFor(ctx: UserContext): string[] {
    if (ctx.mode === "self-hosted") return [""];
    return [ctx.prefix];
  }

  /**
   * Bump the manifest object for the scope that owns `scopedKey`. Writers call
   * this fire-and-forget after any successful mutation so subscribers'
   * cheap HEAD polls observe an ETag change and pull a fresh listing.
   *
   * Slightly over-eager by design: we bump on presign-issue (rather than on
   * the actual S3 PUT), so a never-completed upload causes one wasted refresh
   * on other devices. That's strictly cheaper than verifying every upload.
   */
  private async bumpManifest(
    ctx: UserContext,
    scopedKey: string,
  ): Promise<void> {
    // The disk store tells subscribers about its writes itself.
    if (this.disk) return;
    const scope = this.scopeForKey(ctx, scopedKey);
    if (scope === null) return;
    const key = `${scope}${MANIFEST_KEY}`;
    // Body just needs to be unique so the ETag changes; clients never read it.
    const body = JSON.stringify({
      updatedAt: new Date().toISOString(),
      nonce: randomUUID(),
    });
    try {
      await this.s3Client.send(
        new PutObjectCommand({
          Bucket: this.bucket,
          Key: key,
          Body: body,
          ContentType: "application/json",
        }),
      );
    } catch (err) {
      // Manifest bump failures must NEVER fail the user's request.
      // Subscribers fall back to detecting changes on their next listing.
      this.logger.warn(
        `Manifest bump failed for ${key}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  /**
   * Resolve which scope owns a fully-scoped key. Returns null if the key
   * doesn't belong to a known scope (which shouldn't happen in practice
   * because validateKeyAccess gates the write paths).
   */
  private scopeForKey(ctx: UserContext, scopedKey: string): string | null {
    if (ctx.mode === "self-hosted") return "";
    if (scopedKey.startsWith(ctx.prefix)) return ctx.prefix;
    return null;
  }

  /**
   * Validate that a key is accessible by the user.
   * For cloud mode, key must start with user's prefix or team prefix.
   */
  private validateKeyAccess(ctx: UserContext, key: string): void {
    if (ctx.mode === "self-hosted") return;

    if (key.startsWith(ctx.prefix)) return;

    throw new ForbiddenException("Access denied to this key");
  }

  async stat(dto: StatRequestDto, ctx: UserContext): Promise<StatResponseDto> {
    const key = this.scopeKey(ctx, dto.key);
    this.validateKeyAccess(ctx, key);
    await this.restorePoints.settled(key);

    try {
      const response = await this.s3Client.send(
        new HeadObjectCommand({
          Bucket: this.bucket,
          Key: key,
        }),
      );

      return {
        exists: true,
        lastModified: response.LastModified?.toISOString(),
        size: response.ContentLength,
        // S3 returns user metadata with lowercased keys and no `x-amz-meta-`
        // prefix. Clients read `updated-at` from here to resolve sync conflicts
        // without downloading the object body.
        metadata: response.Metadata,
      };
    } catch (error: unknown) {
      if (
        error &&
        typeof error === "object" &&
        "name" in error &&
        error.name === "NotFound"
      ) {
        return { exists: false };
      }
      throw error;
    }
  }

  async presignUpload(
    dto: PresignUploadRequestDto,
    ctx: UserContext,
  ): Promise<PresignUploadResponseDto> {
    const key = this.scopeKey(ctx, dto.key);
    this.validateKeyAccess(ctx, key);
    this.refuseInsideRestorePoints(ctx, dto.key);
    const lastRestore = await this.settledFor(key, dto.lastRestore);

    if (dto.key.startsWith("tombstones/")) {
      await this.assertMayUnshare(ctx, unshares(dto.key));
    }

    // Check profile limit for cloud users
    if (ctx.mode === "cloud" && ctx.profileLimit > 0) {
      await this.checkProfileLimit(ctx);
    }

    const expiresIn = clampExpiresIn(dto.expiresIn);
    const expiresAt = new Date(Date.now() + expiresIn * 1000);

    // Whitelist metadata to the single key sync relies on, so a client can't
    // sign arbitrary x-amz-meta-* values into its objects.
    const metadata = sanitizeMetadata(dto.metadata);
    const command = new PutCmd({
      Bucket: this.bucket,
      Key: key,
      ContentType: dto.contentType || "application/octet-stream",
      // Signed into the presigned URL as `x-amz-meta-*`. The client must send
      // exactly these headers on the PUT, so we echo them in the response.
      Metadata: metadata,
    });

    const metadataHeaders = new Set(
      Object.keys(metadata ?? {}).map((name) => `x-amz-meta-${name}`),
    );
    const url = await this.presign(command, {
      expiresIn,
      member: memberOf(ctx),
      lastRestore,
      // The AWS presigner otherwise hoists user metadata into the query string.
      // The client echoes the response metadata as headers, so those headers
      // must remain in the request and be covered by SignedHeaders.
      unhoistableHeaders: metadataHeaders,
    });

    // Report profile usage after upload presign if key is under profiles/
    if (ctx.mode === "cloud" && dto.key.startsWith("profiles/")) {
      this.reportProfileUsageAsync(ctx);
    }
    this.recordProfileOwner(ctx, [dto.key]);

    // Notify subscribers via the per-scope manifest. Fire-and-forget; a
    // failure here just means other devices pick up the change on their
    // next full listing instead of immediately.
    void this.bumpManifest(ctx, key);

    return {
      url,
      expiresAt: expiresAt.toISOString(),
      // Echo the metadata we actually signed so the client sends matching
      // x-amz-meta-* headers on the PUT (S3 rejects unsigned ones).
      metadata,
    };
  }

  async presignDownload(
    dto: PresignDownloadRequestDto,
    ctx: UserContext,
  ): Promise<PresignDownloadResponseDto> {
    const key = this.scopeKey(ctx, dto.key);
    this.validateKeyAccess(ctx, key);
    const lastRestore = await this.restorePoints.settled(key);

    const expiresIn = clampExpiresIn(dto.expiresIn);
    const expiresAt = new Date(Date.now() + expiresIn * 1000);

    const command = new GetObjectCommand({
      Bucket: this.bucket,
      Key: key,
    });

    const url = await this.presign(command, {
      expiresIn,
      member: memberOf(ctx),
    });

    return {
      url,
      expiresAt: expiresAt.toISOString(),
      ...(dto.key === `profiles/${profileIdOf(dto.key)}/manifest.json`
        ? { lastRestore }
        : {}),
    };
  }

  async delete(
    dto: DeleteRequestDto,
    ctx: UserContext,
  ): Promise<DeleteResponseDto> {
    const key = this.scopeKey(ctx, dto.key);
    this.validateKeyAccess(ctx, key);
    this.refuseInsideRestorePoints(ctx, dto.key);
    await this.settledFor(key, dto.lastRestore);

    await this.assertMayUnshare(ctx, unshares(dto.key));
    if (dto.tombstoneKey) {
      await this.assertMayUnshare(ctx, unshares(dto.tombstoneKey));
    }

    let deleted = false;
    let tombstoneCreated = false;

    if (dto.tombstoneKey) {
      await this.writeTombstone(ctx, dto.tombstoneKey, {
        id: key,
        deleted_at: dto.deletedAt || new Date().toISOString(),
      });
      tombstoneCreated = true;
    }

    // A restore may have begun meanwhile.
    await this.settledFor(key, dto.lastRestore);
    try {
      await this.s3Client.send(
        new DeleteObjectCommand({
          Bucket: this.bucket,
          Key: key,
        }),
      );
      deleted = true;
    } catch {
      deleted = false;
    }

    // Report profile usage after delete if key is under profiles/
    if (ctx.mode === "cloud" && dto.key.startsWith("profiles/")) {
      this.reportProfileUsageAsync(ctx);
    }

    if (deleted || tombstoneCreated) {
      void this.bumpManifest(ctx, key);
    }

    return { deleted, tombstoneCreated };
  }

  /**
   * The profiles shared on a server with members, each with its synced
   * metadata, or null where that is missing or sealed (encrypted sync).
   */
  async sharedProfiles(): Promise<
    Array<{ id: string; metadata: Record<string, unknown> | null }>
  > {
    const ids: string[] = [];
    let continuationToken: string | undefined;
    do {
      const response = await this.s3Client.send(
        new ListObjectsV2Command({
          Bucket: this.bucket,
          Prefix: "profiles/",
          Delimiter: "/",
          ContinuationToken: continuationToken,
        }),
      );
      for (const common of response.CommonPrefixes ?? []) {
        const id = common.Prefix?.slice("profiles/".length, -1);
        if (id) ids.push(id);
      }
      continuationToken = response.IsTruncated
        ? response.NextContinuationToken
        : undefined;
    } while (continuationToken);
    return Promise.all(
      ids.map(async (id) => ({
        id,
        metadata: await this.readJson(`profiles/${id}/metadata.json`),
      })),
    );
  }

  /** What a shared profile is called; null while its record is sealed. */
  private async profileName(id: string): Promise<string | null> {
    const name = (await this.readJson(`profiles/${id}/metadata.json`))?.name;
    return typeof name === "string" ? name.slice(0, MAX_PROFILE_NAME) : null;
  }

  private async readJson(key: string): Promise<Record<string, unknown> | null> {
    try {
      const response = await this.s3Client.send(
        new GetObjectCommand({ Bucket: this.bucket, Key: key }),
      );
      const chunks: Buffer[] = [];
      for await (const chunk of response.Body as AsyncIterable<Uint8Array>) {
        chunks.push(Buffer.from(chunk));
      }
      const value: unknown = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      return value && typeof value === "object"
        ? (value as Record<string, unknown>)
        : null;
    } catch {
      return null;
    }
  }

  async list(dto: ListRequestDto, ctx?: UserContext): Promise<ListResponseDto> {
    const prefix = ctx ? this.scopeKey(ctx, dto.prefix) : dto.prefix;
    // Enforce scope on the read side too, so a crafted absolute prefix can't
    // enumerate another tenant's objects.
    if (ctx) this.validateKeyAccess(ctx, prefix);
    await this.restorePoints.settled(prefix);

    const response = await this.s3Client.send(
      new ListObjectsV2Command({
        Bucket: this.bucket,
        Prefix: prefix,
        MaxKeys: dto.maxKeys || 1000,
        ContinuationToken: dto.continuationToken,
      }),
    );

    const userPrefix = ctx?.prefix || "";
    const objects = (response.Contents || [])
      // Don't leak donut-sync's internal manifest object to clients.
      .filter((obj) => !(obj.Key || "").endsWith(MANIFEST_KEY))
      .map((obj) => {
        let key = obj.Key || "";
        if (userPrefix && key.startsWith(userPrefix)) {
          key = key.substring(userPrefix.length);
        }
        return {
          key,
          lastModified: obj.LastModified?.toISOString() || "",
          size: obj.Size || 0,
        };
      });

    return {
      objects,
      isTruncated: response.IsTruncated || false,
      nextContinuationToken: response.NextContinuationToken,
    };
  }

  async presignUploadBatch(
    dto: PresignUploadBatchRequestDto,
    ctx: UserContext,
  ): Promise<PresignUploadBatchResponseDto> {
    // Cap batch size: each item triggers a signing operation, so an unbounded
    // array is a CPU/memory amplification vector for an authenticated caller.
    if (
      !Array.isArray(dto.items) ||
      dto.items.length > SyncService.MAX_BATCH_ITEMS
    ) {
      throw new BadRequestException(
        `items must be an array of at most ${SyncService.MAX_BATCH_ITEMS} entries`,
      );
    }
    // Check profile limit for cloud users
    if (ctx.mode === "cloud" && ctx.profileLimit > 0) {
      await this.checkProfileLimit(ctx);
    }

    const expiresIn = clampExpiresIn(dto.expiresIn);
    const expiresAt = new Date(Date.now() + expiresIn * 1000);

    const items = await Promise.all(
      dto.items.map(async (item) => {
        const key = this.scopeKey(ctx, item.key);
        this.validateKeyAccess(ctx, key);
        this.refuseInsideRestorePoints(ctx, item.key);
        const lastRestore = await this.settledFor(key, dto.lastRestore);
        if (item.key.startsWith("tombstones/")) {
          await this.assertMayUnshare(ctx, unshares(item.key));
        }

        const command = new PutCmd({
          Bucket: this.bucket,
          Key: key,
          ContentType: item.contentType || "application/octet-stream",
        });

        const url = await this.presign(command, {
          expiresIn,
          member: memberOf(ctx),
          lastRestore,
        });

        return {
          key: item.key,
          url,
          expiresAt: expiresAt.toISOString(),
        };
      }),
    );

    // Report profile usage if any key is under profiles/
    if (
      ctx.mode === "cloud" &&
      dto.items.some((item) => item.key.startsWith("profiles/"))
    ) {
      this.reportProfileUsageAsync(ctx);
    }
    this.recordProfileOwner(
      ctx,
      dto.items.map((item) => item.key),
    );

    // One bump per scope touched by this batch (usually one).
    if (items.length > 0) {
      const scopesSeen = new Set<string>();
      for (const item of dto.items) {
        const key = this.scopeKey(ctx, item.key);
        const scope = this.scopeForKey(ctx, key);
        if (scope !== null && !scopesSeen.has(scope)) {
          scopesSeen.add(scope);
          // Use any key from the scope; bumpManifest only inspects scope.
          void this.bumpManifest(ctx, key);
        }
      }
    }

    return { items };
  }

  async presignDownloadBatch(
    dto: PresignDownloadBatchRequestDto,
    ctx: UserContext,
  ): Promise<PresignDownloadBatchResponseDto> {
    if (
      !Array.isArray(dto.keys) ||
      dto.keys.length > SyncService.MAX_BATCH_ITEMS
    ) {
      throw new BadRequestException(
        `keys must be an array of at most ${SyncService.MAX_BATCH_ITEMS} entries`,
      );
    }
    const expiresIn = clampExpiresIn(dto.expiresIn);
    const expiresAt = new Date(Date.now() + expiresIn * 1000);

    const items = await Promise.all(
      dto.keys.map(async (rawKey) => {
        const key = this.scopeKey(ctx, rawKey);
        this.validateKeyAccess(ctx, key);
        await this.restorePoints.settled(key);

        const command = new GetObjectCommand({
          Bucket: this.bucket,
          Key: key,
        });

        const url = await this.presign(command, {
          expiresIn,
          member: memberOf(ctx),
        });

        return {
          key: rawKey,
          url,
          expiresAt: expiresAt.toISOString(),
        };
      }),
    );

    return { items };
  }

  async deletePrefix(
    dto: DeletePrefixRequestDto,
    ctx: UserContext,
  ): Promise<DeletePrefixResponseDto> {
    const prefix = this.scopeKey(ctx, dto.prefix);
    // Bulk delete is the highest-blast-radius op, yet it was the only mutating
    // path that skipped this check — so a client passing an absolute prefix
    // (one already starting with its own/team scope, which scopeKey returns
    // verbatim) could wipe an entire shared namespace. Enforce scope, and
    // refuse an empty scoped prefix (which would match the whole scope).
    this.validateKeyAccess(ctx, prefix);
    if (ctx.mode === "cloud" && prefix.length === 0) {
      throw new ForbiddenException("Refusing to delete an empty prefix");
    }
    // On a server with members, a whole profile comes off the server only by
    // the member who shared it or by the owner.
    const profileId = profileIdOf(prefix);
    await this.assertMayUnshare(ctx, profileId);
    if (dto.tombstoneKey) {
      await this.assertMayUnshare(ctx, unshares(dto.tombstoneKey));
    }
    // A member names one entity's own folder (`profiles/<id>/`,
    // `extensions/<id>/file/`): anything shorter, or without its slash, also
    // covers what others shared.
    if (
      ctx.mode === "self-hosted" &&
      ctx.role === "member" &&
      !/^(?!tombstones\/|snapshots\/)[^/]+\/[^/]+\/(.*\/)?$/.test(prefix)
    ) {
      throw new ForbiddenException("Refusing to delete more than one entity");
    }
    let tombstoneCreated = false;
    const wholeProfile = dto.prefix === `profiles/${profileIdOf(dto.prefix)}/`;
    // For the journal, asked while the record is still there.
    const name = wholeProfile ? this.profileName(profileId as string) : null;

    if (dto.tombstoneKey && (await this.holdsAny(prefix))) {
      await this.writeTombstone(ctx, dto.tombstoneKey, {
        prefix: dto.prefix,
        deleted_at: dto.deletedAt || new Date().toISOString(),
      });
      tombstoneCreated = true;
    }
    const removeFiles = () => this.removeUnder(prefix);
    // The points before the files: while any is left, the app asks for this
    // again.
    const deletedCount = wholeProfile
      ? await this.restorePoints.leave(
          this.scopeOf(ctx),
          dto.prefix,
          removeFiles,
        )
      : await removeFiles();

    // Off the server: whoever shares it next is its sharer.
    if (wholeProfile && ctx.mode === "self-hosted") {
      this.workspace.store.forgetProfileOwner(profileId as string);
      if (name && (deletedCount > 0 || tombstoneCreated)) {
        void this.activity.unshared(ctx, profileId as string, name);
      }
    }

    // Report profile usage after prefix delete if prefix is under profiles/
    if (ctx.mode === "cloud" && dto.prefix.startsWith("profiles/")) {
      this.reportProfileUsageAsync(ctx);
    }

    if (deletedCount > 0 || tombstoneCreated) {
      void this.bumpManifest(ctx, prefix);
    }

    return { deletedCount, tombstoneCreated };
  }

  /** Delete every object with the prefix, and say how many there were. */
  private async removeUnder(prefix: string): Promise<number> {
    let deletedCount = 0;
    let continuationToken: string | undefined;
    do {
      const listResponse = await this.s3Client.send(
        new ListObjectsV2Command({
          Bucket: this.bucket,
          Prefix: prefix,
          MaxKeys: 1000,
          ContinuationToken: continuationToken,
        }),
      );

      const objects = listResponse.Contents || [];
      if (objects.length > 0) {
        // Delete objects in batches of 1000 (S3 limit)
        const deleteObjects = objects
          .filter((obj): obj is typeof obj & { Key: string } => !!obj.Key)
          .map((obj) => ({ Key: obj.Key }));

        if (deleteObjects.length > 0) {
          await this.s3Client.send(
            new DeleteObjectsCommand({
              Bucket: this.bucket,
              Delete: {
                Objects: deleteObjects,
                Quiet: true,
              },
            }),
          );
          deletedCount += deleteObjects.length;
        }
      }

      continuationToken = listResponse.NextContinuationToken;
    } while (continuationToken);
    return deletedCount;
  }

  /**
   * What changes in the caller's scopes, for as long as they stay connected:
   * everything there is first, then each change. The disk store tells its own
   * writes; S3 is asked every `pollIntervalMs`.
   */
  subscribe(
    ctx: UserContext,
    pollIntervalMs = 5000,
  ): Observable<SubscribeEventDto> {
    const scopes = this.scopesFor(ctx);
    const changes$ = this.disk
      ? diskChanges(this.disk.store, scopes, pollIntervalMs, this.logger)
      : polledChanges(
          this.s3Client,
          this.bucket,
          scopes,
          pollIntervalMs,
          this.logger,
        );
    // Without its changes a stream would only look alive: end it whole, and
    // the app connects again.
    const over = new Subject<void>();
    const ping$ = interval(30000).pipe(map(() => ({ type: "ping" as const })));
    return merge(
      changes$.pipe(tap({ complete: () => over.next() })),
      ping$,
      this.changeSubject.asObservable(),
    ).pipe(takeUntil(merge(this.stopping, over)));
  }

  /** End every open event stream, so the server can stop. */
  endStreams(): void {
    this.stopping.next();
  }

  emitChange(event: SubscribeEventDto) {
    this.changeSubject.next(event);
  }

  async cleanupExcessProfiles(
    userId: string,
    maxProfiles: number,
  ): Promise<{ deletedProfiles: string[]; remaining: number }> {
    const userPrefix = `users/${userId}/`;
    const profilePrefix = `${userPrefix}profiles/`;

    // List all profile directories
    const profiles: { id: string; lastModified: Date }[] = [];
    let continuationToken: string | undefined;

    do {
      const result = await this.s3Client.send(
        new ListObjectsV2Command({
          Bucket: this.bucket,
          Prefix: profilePrefix,
          Delimiter: "/",
          MaxKeys: 1000,
          ContinuationToken: continuationToken,
        }),
      );

      if (result.CommonPrefixes) {
        for (const cp of result.CommonPrefixes) {
          if (!cp.Prefix) continue;
          const profileId = cp.Prefix.replace(profilePrefix, "").replace(
            /\/$/,
            "",
          );

          // Get creation time from first object in the profile directory
          const objects = await this.s3Client.send(
            new ListObjectsV2Command({
              Bucket: this.bucket,
              Prefix: cp.Prefix,
              MaxKeys: 1,
            }),
          );

          const firstObj = objects.Contents?.[0];
          profiles.push({
            id: profileId,
            lastModified: firstObj?.LastModified || new Date(0),
          });
        }
      }

      continuationToken = result.NextContinuationToken;
    } while (continuationToken);

    if (profiles.length <= maxProfiles) {
      return { deletedProfiles: [], remaining: profiles.length };
    }

    // Sort newest first — delete newest excess profiles
    profiles.sort(
      (a, b) => b.lastModified.getTime() - a.lastModified.getTime(),
    );

    const excessCount = profiles.length - maxProfiles;
    const toDelete = profiles.slice(0, excessCount);
    const deletedProfiles: string[] = [];

    for (const profile of toDelete) {
      const prefix = `${profilePrefix}${profile.id}/`;

      // Delete all objects under this profile
      let delToken: string | undefined;
      do {
        const listResult = await this.s3Client.send(
          new ListObjectsV2Command({
            Bucket: this.bucket,
            Prefix: prefix,
            MaxKeys: 1000,
            ContinuationToken: delToken,
          }),
        );

        const objects = listResult.Contents || [];
        if (objects.length > 0) {
          const deleteObjects = objects
            .filter((obj): obj is typeof obj & { Key: string } => !!obj.Key)
            .map((obj) => ({ Key: obj.Key }));

          if (deleteObjects.length > 0) {
            await this.s3Client.send(
              new DeleteObjectsCommand({
                Bucket: this.bucket,
                Delete: { Objects: deleteObjects, Quiet: true },
              }),
            );
          }
        }

        delToken = listResult.NextContinuationToken;
      } while (delToken);

      // Create tombstone
      const tombstoneKey = `${userPrefix}tombstones/profiles/${profile.id}`;
      const tombstoneData = JSON.stringify({
        prefix: `profiles/${profile.id}/`,
        deleted_at: new Date().toISOString(),
        reason: "excess_profile_cleanup",
      });

      await this.s3Client.send(
        new PutObjectCommand({
          Bucket: this.bucket,
          Key: tombstoneKey,
          Body: tombstoneData,
          ContentType: "application/json",
        }),
      );

      deletedProfiles.push(profile.id);
      this.logger.log(
        `Cleaned up excess profile ${profile.id} for user ${userId}`,
      );
    }

    // Report updated profile usage to backend
    const remaining = profiles.length - deletedProfiles.length;
    await this.reportProfileUsage(userId, remaining).catch((err) =>
      this.logger.warn(`Failed to report usage after cleanup: ${err.message}`),
    );

    return { deletedProfiles, remaining };
  }

  /**
   * Check if the user has reached their profile limit.
   * Counts objects in the profiles/ prefix.
   */
  private async checkProfileLimit(ctx: UserContext): Promise<void> {
    if (ctx.profileLimit <= 0) return; // 0 = unlimited

    let count = 0;

    const userResult = await this.s3Client.send(
      new ListObjectsV2Command({
        Bucket: this.bucket,
        Prefix: `${ctx.prefix}profiles/`,
        Delimiter: "/",
      }),
    );
    count += userResult.CommonPrefixes?.length || 0;

    // ctx.prefix is already the effective namespace (the team owner's, for a
    // team member) and ctx.profileLimit the effective (team) limit, so this
    // single check covers both personal and team accounts.
    if (count >= ctx.profileLimit) {
      throw new ForbiddenException(
        `Profile limit reached (${ctx.profileLimit}). Upgrade your plan for more profiles.`,
      );
    }
  }

  /**
   * Count the number of distinct profile directories for a user.
   */
  private async countProfiles(ctx: UserContext): Promise<number> {
    const profilePrefix = `${ctx.prefix}profiles/`;
    let count = 0;
    let continuationToken: string | undefined;

    do {
      const result = await this.s3Client.send(
        new ListObjectsV2Command({
          Bucket: this.bucket,
          Prefix: profilePrefix,
          Delimiter: "/",
          MaxKeys: 1000,
          ContinuationToken: continuationToken,
        }),
      );
      count += result.CommonPrefixes?.length || 0;
      continuationToken = result.NextContinuationToken;
    } while (continuationToken);

    return count;
  }

  /**
   * Extract user ID from context prefix (e.g. "users/abc-123/" → "abc-123").
   */
  private extractUserId(ctx: UserContext): string | null {
    const match = ctx.prefix.match(/^users\/([^/]+)\/$/);
    return match ? match[1] : null;
  }

  /**
   * Fire-and-forget: count profiles and report to backend. The count is for the
   * effective namespace (the team owner's, for a team member), reported against
   * that namespace's user id — i.e. the team account for teams.
   */
  private reportProfileUsageAsync(ctx: UserContext): void {
    if (!this.backendInternalUrl || !this.backendInternalKey) return;

    const userId = this.extractUserId(ctx);
    if (!userId) return;

    this.countProfiles(ctx)
      .then((count) => this.reportProfileUsage(userId, count))
      .catch((err) =>
        this.logger.warn(`Failed to report profile usage: ${err.message}`),
      );
  }

  private async reportProfileUsage(
    userId: string,
    count: number,
  ): Promise<void> {
    const url = `${this.backendInternalUrl}/api/auth/internal/profile-usage`;
    const response = await fetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "x-internal-key": this.backendInternalKey ?? "undefined",
      },
      body: JSON.stringify({ userId, count }),
    });

    if (!response.ok) {
      this.logger.warn(
        `Profile usage report failed: ${response.status} ${response.statusText}`,
      );
    }
  }
}
