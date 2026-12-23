import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { PickedFile } from "@/hooks/use-file-drop";
import { useTeamLocks } from "@/hooks/use-team-locks";
import { isBackendErrorCode } from "@/lib/backend-errors";
import { canCopyCookiesFrom } from "@/lib/cookie-copy";
import {
  acceptSimilar,
  afterImport,
  type CookieFileChoices,
  type CookieFileRefusal,
  type CookieFileRow,
  filesPerProfile,
  type LoadedCookieFile,
  type RowSurroundings,
  refusalFor,
  rowsToImport,
  stopRun,
  toItems,
  toRows,
  undecidedFirst,
  withoutRepeats,
} from "@/lib/cookie-files";
import type {
  BrowserProfile,
  CookieFileMatch,
  CookieFileOutcome,
  CookieWriteMode,
  ProfileLockInfo,
} from "@/types";

export interface RefusedCookieFile {
  id: string;
  name: string;
  reason: CookieFileRefusal | "unreadable";
}

export interface CookieFileReport {
  row: CookieFileRow;
  outcome: CookieFileOutcome;
}

interface Progress {
  done: number;
  total: number;
}

/** How soon to ask again when an import had nothing to stop yet. */
const STOP_RETRY_MS = 150;

const code = (value: string, params?: Record<string, string>) =>
  JSON.stringify({ code: value, params });

const pause = () =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, STOP_RETRY_MS);
  });

/** Why a profile open at another member takes no cookies. */
function memberBlocker(lock: ProfileLockInfo | undefined): string {
  const email = lock?.lockedByEmail;
  return email
    ? code("PROFILE_LOCKED_BY_MEMBER", { email })
    : code("PROFILE_LOCKED_ELSEWHERE");
}

/** Why a profile takes no cookies now, as far as this window can tell. */
function profileBlocker(
  profile: BrowserProfile | undefined,
  isRunning: boolean,
): string | null {
  if (!profile) return code("PROFILE_NOT_FOUND");
  if (!canCopyCookiesFrom(profile)) {
    return code("COOKIE_FILES_ENGINE_UNSUPPORTED");
  }
  if (profile.ephemeral) return code("COOKIE_FILES_PROFILE_KEEPS_NOTHING");
  if (profile.bulk_locked) return code("PROFILE_BULK_LOCKED");
  if (isRunning) return code("COOKIE_IMPORT_BROWSER_RUNNING");
  if (profile.password_protected) {
    return code("COOKIE_IMPORT_PROFILE_PROTECTED");
  }
  return null;
}

/** Read files one after another, leaving out those over a limit. */
async function loadFiles(
  picked: readonly PickedFile[],
  loaded: readonly LoadedCookieFile[],
): Promise<{ files: LoadedCookieFile[]; refused: RefusedCookieFile[] }> {
  const files: LoadedCookieFile[] = [];
  const refused: RefusedCookieFile[] = [];
  let count = loaded.length;
  let total = loaded.reduce((sum, file) => sum + file.bytes, 0);
  for (const file of picked) {
    // macOS spells й and é in file names as two characters each.
    const name = file.name.normalize("NFC");
    const refuse = (reason: RefusedCookieFile["reason"]) => {
      refused.push({ id: crypto.randomUUID(), name, reason });
    };
    const early = refusalFor(file.bytes ?? 0, { count, bytes: total });
    if (early) {
      refuse(early);
      continue;
    }
    try {
      const content = await file.read();
      const bytes = file.bytes ?? new TextEncoder().encode(content).length;
      const late = refusalFor(bytes, { count, bytes: total });
      if (late) {
        refuse(late);
        continue;
      }
      files.push({
        id: crypto.randomUUID(),
        name,
        content,
        bytes,
        imported: [],
      });
      count += 1;
      total += bytes;
    } catch (error) {
      refuse(
        isBackendErrorCode(error, "DROPPED_FILE_TOO_LARGE")
          ? "tooLarge"
          : "unreadable",
      );
    }
  }
  return { files, refused };
}

interface CookieFileImportOptions {
  profiles: BrowserProfile[];
  /** The profiles the import is for, or null for all of them. */
  profileIds: string[] | null;
  runningProfiles: Set<string>;
  /** This member's id, whose own locks are no obstacle. */
  memberId: string | undefined;
  onImportingChange: (importing: boolean) => void;
}

/** Everything the cookie files dialog knows and does. */
export function useCookieFileImport({
  profiles,
  profileIds,
  runningProfiles,
  memberId,
  onImportingChange,
}: CookieFileImportOptions) {
  const [files, setFiles] = useState<LoadedCookieFile[]>([]);
  const [rows, setRows] = useState<CookieFileRow[]>([]);
  const [choices, setChoices] = useState<CookieFileChoices>({});
  const [refused, setRefused] = useState<RefusedCookieFile[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [isReading, setIsReading] = useState(false);
  const [mode, setMode] = useState<CookieWriteMode>("merge");
  const [includeExpired, setIncludeExpired] = useState(false);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [isStopping, setIsStopping] = useState(false);
  const [reports, setReports] = useState<CookieFileReport[] | null>(null);
  const [filledProfiles, setFilledProfiles] = useState<ReadonlySet<string>>(
    new Set(),
  );
  const isRunning = useRef(false);
  const { isProfileLocked, getLockInfo } = useTeamLocks(memberId);
  const isImporting = progress !== null;

  useEffect(() => {
    onImportingChange(isImporting);
  }, [isImporting, onImportingChange]);

  useEffect(() => {
    const unlisten = listen<Progress>("cookie-files-progress", (event) => {
      setProgress((current) => (current ? event.payload : null));
    });
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);

  const byId = useMemo(
    () => new Map(profiles.map((profile) => [profile.id, profile])),
    [profiles],
  );

  // Only the backend knows of a remote session. The rest is read from the
  // profiles as they are now, so a row is free again once its browser closes.
  const reportedBlockers = useMemo(
    () =>
      new Map(
        rows.flatMap(({ match }) =>
          match.profileId &&
          match.blockedBy &&
          isBackendErrorCode(match.blockedBy, "COOKIE_IMPORT_REMOTE_SESSION")
            ? [[match.profileId, match.blockedBy] as const]
            : [],
        ),
      ),
    [rows],
  );

  const blockerOf = useCallback(
    (profileId: string): string | null =>
      profileBlocker(byId.get(profileId), runningProfiles.has(profileId)) ??
      (isProfileLocked(profileId)
        ? memberBlocker(getLockInfo(profileId))
        : null) ??
      reportedBlockers.get(profileId) ??
      null,
    [byId, runningProfiles, isProfileLocked, getLockInfo, reportedBlockers],
  );

  const around: RowSurroundings = useMemo(
    () => ({
      choices,
      includeExpired,
      mode,
      filesPerProfile: filesPerProfile(rows, { choices, includeExpired }),
      filledProfiles,
      isBlocked: (profileId) => blockerOf(profileId) !== null,
      clearsOnClose: (profileId) =>
        byId.get(profileId)?.clear_on_close === true,
    }),
    [rows, choices, includeExpired, mode, filledProfiles, blockerOf, byId],
  );
  const ready = useMemo(() => rowsToImport(rows, around), [rows, around]);

  const addFiles = async (picked: PickedFile[]) => {
    if (picked.length === 0 || isReading) return;
    setIsReading(true);
    setError(null);
    try {
      const read = await loadFiles(picked, files);
      setRefused(read.refused);
      const next = [...files, ...withoutRepeats(files, read.files)];
      if (next.length === files.length) return;
      const matches = await invoke<CookieFileMatch[]>("match_cookie_files", {
        files: next.map(({ name, content, imported }) => ({
          name,
          content,
          imported,
        })),
        profileIds,
      });
      setFiles(next);
      setRows(undecidedFirst(toRows(next, matches), choices));
    } catch (caught) {
      setError(caught);
    } finally {
      setIsReading(false);
    }
  };

  const choose = useCallback((rowId: string, profileId: string | null) => {
    setChoices((current) => ({ ...current, [rowId]: profileId }));
  }, []);

  const acceptAllSimilar = () => setChoices(acceptSimilar(rows, choices));

  const startImport = async () => {
    const sent = ready;
    isRunning.current = true;
    setError(null);
    setRefused([]);
    setProgress({ done: 0, total: sent.length });
    try {
      const outcomes = await invoke<CookieFileOutcome[]>(
        "import_cookie_files",
        { items: toItems(sent, choices), mode, includeExpired },
      );
      setReports(
        sent.flatMap((row, index) => {
          const outcome = outcomes[index];
          return outcome ? [{ row, outcome }] : [];
        }),
      );
    } catch (caught) {
      setError(caught);
    } finally {
      isRunning.current = false;
      setProgress(null);
      setIsStopping(false);
    }
  };

  const stopImport = async () => {
    setIsStopping(true);
    try {
      await stopRun(
        () => invoke<boolean>("cancel_import_cookie_files"),
        () => isRunning.current,
        pause,
      );
    } catch (caught) {
      setIsStopping(false);
      setError(caught);
    }
  };

  /** Return to the table with the files that are not imported yet. */
  const backToFiles = () => {
    const written = (reports ?? []).filter(
      (report) => report.outcome.error === null,
    );
    const done = new Set(written.map((report) => report.row.id));
    const left = afterImport(files, rows, done);
    setRows(left.rows);
    setFiles(left.files);
    setFilledProfiles(
      new Set([
        ...filledProfiles,
        ...written.map((report) => report.outcome.profileId),
      ]),
    );
    setReports(null);
  };

  return {
    rows,
    ready,
    around,
    refused,
    error,
    isReading,
    mode,
    setMode,
    includeExpired,
    setIncludeExpired,
    progress,
    isStopping,
    reports,
    blockerOf,
    addFiles,
    choose,
    acceptAllSimilar,
    startImport,
    stopImport,
    backToFiles,
  };
}
