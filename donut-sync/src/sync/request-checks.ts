import { BadRequestException } from "@nestjs/common";
import { DiskObjectStore } from "../storage/disk-object-store.js";
import type {
  DeletePrefixRequestDto,
  DeleteRequestDto,
  ListRequestDto,
  PresignDownloadBatchRequestDto,
  PresignUploadBatchRequestDto,
  PresignUploadRequestDto,
} from "./dto/sync.dto.js";

/** The shape of what arrives under `/v1/objects/`, checked before any of it is
 * used. Every function throws a 400 or gives the request back. */

const MAX_KEY_LENGTH = 1024;
const MAX_LIST_KEYS = 1000;
/** How far ahead of this server's clock an edit date may be. */
const MAX_CLOCK_SKEW_SECS = 86_400;
const TOMBSTONES = "tombstones/";

function refuse(what: string): never {
  throw new BadRequestException(`Invalid ${what}`);
}

function checkKey(key: unknown, what = "key"): void {
  try {
    DiskObjectStore.segments(key as string);
  } catch {
    refuse(what);
  }
}

function checkPrefix(prefix: unknown): void {
  if (
    typeof prefix !== "string" ||
    prefix.length > MAX_KEY_LENGTH ||
    prefix.includes("\0")
  ) {
    refuse("prefix");
  }
}

/** Deletion marks live in one folder; nothing else is ever overwritten by one. */
function checkTombstone(key: unknown): void {
  if (key === undefined || key === null) return;
  checkKey(key, "tombstoneKey");
  if (!(key as string).startsWith(TOMBSTONES)) refuse("tombstoneKey");
}

export function withKey<T extends { key: string }>(dto: T): T {
  checkKey(dto?.key);
  return dto;
}

export function uploadRequest(
  dto: PresignUploadRequestDto,
): PresignUploadRequestDto {
  withKey(dto);
  const updatedAt = dto.metadata?.["updated-at"];
  if (updatedAt !== undefined) {
    const latest = Date.now() / 1000 + MAX_CLOCK_SKEW_SECS;
    if (!/^\d{1,12}$/.test(String(updatedAt)) || Number(updatedAt) > latest) {
      refuse("updated-at: check this computer's clock");
    }
  }
  return dto;
}

export function uploadBatch(
  dto: PresignUploadBatchRequestDto,
): PresignUploadBatchRequestDto {
  if (!Array.isArray(dto?.items)) refuse("items");
  for (const item of dto.items) withKey(item);
  return dto;
}

export function downloadBatch(
  dto: PresignDownloadBatchRequestDto,
): PresignDownloadBatchRequestDto {
  if (!Array.isArray(dto?.keys)) refuse("keys");
  for (const key of dto.keys) checkKey(key);
  return dto;
}

export function deleteRequest(dto: DeleteRequestDto): DeleteRequestDto {
  withKey(dto);
  checkTombstone(dto.tombstoneKey);
  return dto;
}

export function deletePrefixRequest(
  dto: DeletePrefixRequestDto,
): DeletePrefixRequestDto {
  checkPrefix(dto?.prefix);
  checkTombstone(dto.tombstoneKey);
  return dto;
}

export function listRequest(dto: ListRequestDto): ListRequestDto {
  checkPrefix(dto?.prefix);
  const { maxKeys, continuationToken } = dto;
  if (maxKeys != null && (!Number.isInteger(maxKeys) || maxKeys < 0)) {
    refuse("maxKeys");
  }
  if (continuationToken != null && typeof continuationToken !== "string") {
    refuse("continuationToken");
  }
  return maxKeys && maxKeys > MAX_LIST_KEYS
    ? { ...dto, maxKeys: MAX_LIST_KEYS }
    : dto;
}
