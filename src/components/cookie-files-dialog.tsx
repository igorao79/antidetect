"use client";

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuFileUp, LuPlus } from "react-icons/lu";
import { CookieFilesResult } from "@/components/cookie-files-result";
import { CookieFilesTable } from "@/components/cookie-files-table";
import { CookieWriteModeChoice } from "@/components/cookie-write-mode-choice";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Progress } from "@/components/ui/progress";
import { RippleButton } from "@/components/ui/ripple";
import {
  type CookieFileReport,
  type RefusedCookieFile,
  useCookieFileImport,
} from "@/hooks/use-cookie-file-import";
import { pickedFromList, useFileDrop } from "@/hooks/use-file-drop";
import { translateBackendError } from "@/lib/backend-errors";
import {
  COOKIE_FILE_ACCEPT,
  COOKIE_FILE_LIMITS,
  isUnconfirmed,
  profilesOf,
  sitesToWrite,
} from "@/lib/cookie-files";
import { playUiSound } from "@/lib/ui-sounds";
import { cn } from "@/lib/utils";
import type { BrowserProfile } from "@/types";

const MEGABYTE = 1024 * 1024;

interface CookieFilesDialogProps {
  isOpen: boolean;
  onClose: () => void;
  profiles: BrowserProfile[];
  /** The profiles the import is for, or null for all of them. */
  profileIds: string[] | null;
  runningProfiles: Set<string>;
  /** This member's id on the server the profiles are shared through. */
  memberId: string | undefined;
}

/** Imports many cookie files at once, one per profile. */
export function CookieFilesDialog({
  isOpen,
  onClose,
  ...content
}: CookieFilesDialogProps) {
  const [isImporting, setIsImporting] = useState(false);
  return (
    <Dialog
      open={isOpen}
      onOpenChange={(open) => {
        if (!open && !isImporting) onClose();
      }}
    >
      <DialogContent
        dismissible={!isImporting}
        className="flex max-h-[calc(100vh-2rem)] max-w-[min(64rem,calc(100%-2rem))] flex-col"
      >
        <CookieFilesContent
          {...content}
          onClose={onClose}
          onImportingChange={setIsImporting}
        />
      </DialogContent>
    </Dialog>
  );
}

type CookieFileImport = ReturnType<typeof useCookieFileImport>;

/** Each step replaces the last one's buttons, so the focus moves along. */
function useStepFocus(step: string) {
  const footer = useRef<HTMLDivElement>(null);
  const [firstStep] = useState(step);
  useEffect(() => {
    if (step === firstStep) return;
    footer.current
      ?.querySelector<HTMLElement>("[data-step-focus]")
      ?.focus({ preventScroll: true });
  }, [step, firstStep]);
  return footer;
}

function stepOf(files: CookieFileImport): string {
  if (files.reports) return "results";
  if (files.progress) return "importing";
  return files.rows.length > 0 ? "files" : "empty";
}

/** How many profiles got cookies. */
function filledProfiles(reports: CookieFileReport[]): number {
  return new Set(
    reports
      .filter((report) => report.outcome.error === null)
      .map((report) => report.outcome.profileId),
  ).size;
}

type CookieFilesContentProps = Omit<CookieFilesDialogProps, "isOpen"> & {
  onImportingChange: (importing: boolean) => void;
};

function CookieFilesContent({
  onClose,
  profiles,
  profileIds,
  runningProfiles,
  memberId,
  onImportingChange,
}: CookieFilesContentProps) {
  const { t } = useTranslation();
  const input = useRef<HTMLInputElement>(null);
  const files = useCookieFileImport({
    profiles,
    profileIds,
    runningProfiles,
    memberId,
    onImportingChange,
  });
  const { isDragging, dropHandlers } = useFileDrop(
    (dropped) => {
      playUiSound("drop");
      void files.addFiles(dropped);
    },
    files.isReading || files.progress !== null || files.reports !== null,
  );
  const choose = useCallback(() => input.current?.click(), []);
  const footer = useStepFocus(stepOf(files));

  return (
    <>
      <DialogHeader>
        <DialogTitle>{t("cookieFiles.action")}</DialogTitle>
        <DialogDescription role="status">
          <Lead reports={files.reports} selected={profileIds?.length ?? null} />
        </DialogDescription>
      </DialogHeader>

      <input
        ref={input}
        type="file"
        multiple
        hidden
        data-slot="cookie-files-input"
        accept={COOKIE_FILE_ACCEPT}
        onChange={(event) => {
          const picked = pickedFromList(event.target.files ?? []);
          event.target.value = "";
          void files.addFiles(picked);
        }}
      />

      {files.reports ? (
        <CookieFilesResult
          reports={files.reports}
          leftOut={files.rows.length - files.reports.length}
          profiles={profiles}
        />
      ) : (
        <div
          {...dropHandlers}
          className="relative flex min-h-0 flex-1 flex-col gap-4"
        >
          {files.rows.length > 0 ? (
            <FilesStep
              files={files}
              profiles={profiles}
              profileIds={profileIds}
              isDragging={isDragging}
            />
          ) : (
            <EmptyDropZone
              isDragging={isDragging}
              isReading={files.isReading}
              onChoose={choose}
            />
          )}
          <RefusedFiles refused={files.refused} />
        </div>
      )}

      {files.error !== null && (
        <p
          role="alert"
          className="rounded-md bg-destructive/10 p-3 text-sm text-destructive-text"
        >
          {translateBackendError(t, files.error)}
        </p>
      )}
      <ImportProgress files={files} />

      <DialogFooter ref={footer}>
        <FooterActions files={files} onChoose={choose} onClose={onClose} />
      </DialogFooter>
    </>
  );
}

/** What to do here, and at the end what came of it. */
function Lead({
  reports,
  selected,
}: {
  reports: CookieFileReport[] | null;
  selected: number | null;
}) {
  const { t } = useTranslation();
  if (reports) {
    const filled = filledProfiles(reports);
    return (
      <span className="font-medium text-foreground">
        {filled > 0
          ? t("cookieFiles.importedInto", { count: filled })
          : t("cookieFiles.nothingImported")}
      </span>
    );
  }
  return (
    <>
      {t("cookieFiles.description")}
      {selected !== null && (
        <> {t("cookieFiles.forSelected", { count: selected })}</>
      )}
    </>
  );
}

function FilesStep({
  files,
  profiles,
  profileIds,
  isDragging,
}: {
  files: CookieFileImport;
  profiles: BrowserProfile[];
  profileIds: string[] | null;
  isDragging: boolean;
}) {
  const { t } = useTranslation();
  const isImporting = files.progress !== null;
  const { ready, mode, includeExpired } = files;
  const sites = useMemo(
    () => sitesToWrite(ready, includeExpired),
    [ready, includeExpired],
  );
  const hasExpired = files.rows.some((row) => row.match.expired > 0);
  return (
    <>
      <SimilarNames files={files} />
      <CookieFilesTable
        rows={files.rows}
        around={files.around}
        profiles={profiles}
        profileIds={profileIds}
        disabled={files.isReading || isImporting}
        blockerOf={files.blockerOf}
        onChoose={files.choose}
      />
      {isDragging && (
        <div className="pointer-events-none absolute inset-0 z-20 flex items-center justify-center rounded-md border-2 border-dashed border-primary bg-background/80 text-sm font-medium">
          {t("cookieFiles.dropActive")}
        </div>
      )}
      <CookieWriteModeChoice
        mode={mode}
        onModeChange={files.setMode}
        disabled={isImporting}
        descriptions={{
          merge: t("cookieFiles.modeMerge"),
          replace: t("cookieFiles.modeReplace"),
        }}
        replaceNote={
          mode === "replaceMatchingSites" && sites > 0
            ? t("cookieFiles.replacedSites", { count: sites })
            : null
        }
        className="sm:grid-cols-2"
      />
      {hasExpired && (
        <label
          htmlFor="cookie-files-expired"
          className="flex cursor-pointer items-center gap-2 text-sm"
        >
          <Checkbox
            id="cookie-files-expired"
            checked={includeExpired}
            disabled={isImporting}
            onCheckedChange={(state) => {
              files.setIncludeExpired(state === true);
            }}
          />
          {t("cookies.paste.includeExpired")}
        </label>
      )}
    </>
  );
}

/** How many matches wait for a yes, and one button to say it to all. */
function SimilarNames({ files }: { files: CookieFileImport }) {
  const { t } = useTranslation();
  const count = files.rows.filter((row) =>
    isUnconfirmed(row, files.around.choices),
  ).length;
  if (count === 0) return null;
  return (
    <div
      data-slot="cookie-files-similar"
      className="flex shrink-0 items-center gap-3 rounded-md bg-warning/10 px-3 py-2 text-xs text-warning-text"
    >
      <p className="min-w-0 flex-1">{t("cookieFiles.similar", { count })}</p>
      <Button
        size="sm"
        variant="soft"
        disabled={files.isReading || files.progress !== null}
        onClick={files.acceptAllSimilar}
      >
        {t("cookieFiles.acceptSimilar")}
      </Button>
    </div>
  );
}

function ImportProgress({ files }: { files: CookieFileImport }) {
  const { t } = useTranslation();
  if (!files.progress) return null;
  const { done, total } = files.progress;
  const progress = t("cookieFiles.progress", { done, total });
  return (
    <div className="space-y-1.5" role="status">
      <Progress value={(done / total) * 100} aria-label={progress} />
      <p className="text-xs text-muted-foreground tabular-nums">
        {files.isStopping ? t("cookieFiles.stopping") : progress}
      </p>
    </div>
  );
}

function FooterActions({
  files,
  onChoose,
  onClose,
}: {
  files: CookieFileImport;
  onChoose: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  if (files.progress) {
    return (
      <RippleButton
        variant="outline"
        data-step-focus
        disabled={files.isStopping}
        onClick={() => void files.stopImport()}
      >
        {t("common.buttons.stop")}
      </RippleButton>
    );
  }
  if (files.reports) {
    const written = files.reports.filter(
      (report) => report.outcome.error === null,
    ).length;
    return (
      <>
        {files.rows.length > written && (
          <RippleButton variant="outline" onClick={files.backToFiles}>
            {t("cookieFiles.backToFiles")}
          </RippleButton>
        )}
        <RippleButton data-step-focus onClick={onClose}>
          {t("common.buttons.close")}
        </RippleButton>
      </>
    );
  }
  const targets = profilesOf(files.ready, files.around.choices);
  return (
    <>
      {files.rows.length > 0 && (
        <Button
          variant="ghost"
          className="mr-auto"
          data-step-focus
          disabled={files.isReading}
          onClick={onChoose}
        >
          <LuPlus aria-hidden="true" />
          {t(files.isReading ? "cookieFiles.reading" : "cookieFiles.addMore")}
        </Button>
      )}
      <RippleButton variant="outline" onClick={onClose}>
        {t("common.buttons.cancel")}
      </RippleButton>
      <RippleButton
        disabled={files.isReading || targets === 0}
        onClick={() => void files.startImport()}
      >
        {targets > 0
          ? t("cookieFiles.importInto", { count: targets })
          : t("common.buttons.import")}
      </RippleButton>
    </>
  );
}

function EmptyDropZone({
  isDragging,
  isReading,
  onChoose,
}: {
  isDragging: boolean;
  isReading: boolean;
  onChoose: () => void;
}) {
  const { t } = useTranslation();
  const lead = isReading
    ? t("cookieFiles.reading")
    : t(isDragging ? "cookieFiles.dropActive" : "cookieFiles.drop");
  return (
    <div
      className={cn(
        "flex flex-col items-center gap-3 rounded-lg border border-dashed px-6 py-12 text-center transition-colors",
        isDragging && "border-primary bg-primary/5",
      )}
    >
      <LuFileUp aria-hidden="true" className="size-7 text-muted-foreground" />
      <div className="space-y-1">
        <p className="text-sm font-medium">{lead}</p>
        <p className="text-xs text-muted-foreground">
          {t("cookieFiles.limits", {
            files: COOKIE_FILE_LIMITS.files,
            size: COOKIE_FILE_LIMITS.fileBytes / MEGABYTE,
          })}
        </p>
      </div>
      <Button variant="soft" disabled={isReading} onClick={onChoose}>
        {t("cookieFiles.choose")}
      </Button>
    </div>
  );
}

const REFUSAL_LIMITS: Record<RefusedCookieFile["reason"], number> = {
  tooLarge: COOKIE_FILE_LIMITS.fileBytes / MEGABYTE,
  tooMany: COOKIE_FILE_LIMITS.files,
  totalTooLarge: COOKIE_FILE_LIMITS.totalBytes / MEGABYTE,
  unreadable: 0,
};

function RefusedFiles({ refused }: { refused: RefusedCookieFile[] }) {
  const { t } = useTranslation();
  if (refused.length === 0) return null;
  return (
    <div
      role="alert"
      className="max-h-24 shrink-0 space-y-1 overflow-y-auto rounded-md bg-warning/10 p-3 text-xs text-warning-text"
    >
      <p className="font-medium">
        {t("cookieFiles.refusedTitle", { count: refused.length })}
      </p>
      <ul className="space-y-0.5">
        {refused.map((file) => (
          <li key={file.id} className="break-words">
            {t(`cookieFiles.refused.${file.reason}`, {
              name: file.name,
              max: REFUSAL_LIMITS[file.reason],
            })}
          </li>
        ))}
      </ul>
    </div>
  );
}
