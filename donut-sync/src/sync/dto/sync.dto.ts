export class StatRequestDto {
  key: string;
}

export class StatResponseDto {
  exists: boolean;
  lastModified?: string;
  size?: number;
  // User-defined S3 object metadata (lowercased keys, no `x-amz-meta-` prefix).
  // Carries `updated-at` for sync conflict resolution via HEAD (no body GET).
  metadata?: Record<string, string>;
}

export class PresignUploadRequestDto {
  key: string;
  contentType?: string;
  expiresIn?: number;
  // Object metadata to sign into the presigned PUT as `x-amz-meta-*`.
  metadata?: Record<string, string>;
  // What `presign-download` said of the profile's manifest when the sync
  // began. The upload is refused when the profile was restored since.
  lastRestore?: number;
}

export class PresignUploadResponseDto {
  url: string;
  expiresAt: string;
  // Metadata the server actually signed; the client must echo it as
  // `x-amz-meta-*` headers on the PUT (older clients/servers omit it).
  metadata?: Record<string, string>;
}

export class PresignDownloadRequestDto {
  key: string;
  expiresIn?: number;
}

export class PresignDownloadResponseDto {
  url: string;
  expiresAt: string;
  // With a profile's manifest: when the profile was last restored, 0 for never.
  lastRestore?: number;
}

export class DeleteRequestDto {
  key: string;
  tombstoneKey?: string;
  deletedAt?: string;
  // As with an upload.
  lastRestore?: number;
}

export class DeleteResponseDto {
  deleted: boolean;
  tombstoneCreated: boolean;
}

export class ListRequestDto {
  prefix: string;
  maxKeys?: number;
  continuationToken?: string;
}

export class ListObjectDto {
  key: string;
  lastModified: string;
  size: number;
}

export class ListResponseDto {
  objects: ListObjectDto[];
  isTruncated: boolean;
  nextContinuationToken?: string;
}

export class SubscribeEventDto {
  /** `lock`: a profile lock was taken or given back (self-hosted servers). */
  type: "change" | "delete" | "ping" | "lock";
  key?: string;
  lastModified?: string;
  size?: number;
}

// Batch presign DTOs
export class PresignUploadBatchItemDto {
  key: string;
  contentType?: string;
}

export class PresignUploadBatchRequestDto {
  items: PresignUploadBatchItemDto[];
  expiresIn?: number;
  // As with a single upload, for every item.
  lastRestore?: number;
}

export class PresignUploadBatchItemResponseDto {
  key: string;
  url: string;
  expiresAt: string;
}

export class PresignUploadBatchResponseDto {
  items: PresignUploadBatchItemResponseDto[];
}

export class PresignDownloadBatchRequestDto {
  keys: string[];
  expiresIn?: number;
}

export class PresignDownloadBatchItemResponseDto {
  key: string;
  url: string;
  expiresAt: string;
}

export class PresignDownloadBatchResponseDto {
  items: PresignDownloadBatchItemResponseDto[];
}

// Delete prefix DTOs
export class DeletePrefixRequestDto {
  prefix: string;
  tombstoneKey?: string;
  deletedAt?: string;
}

export class DeletePrefixResponseDto {
  deletedCount: number;
  tombstoneCreated: boolean;
}
