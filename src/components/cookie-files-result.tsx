"use client";

import { useTranslation } from "react-i18next";
import { LuCircleCheck, LuCircleX } from "react-icons/lu";
import type { CookieFileReport } from "@/hooks/use-cookie-file-import";
import { translateBackendError } from "@/lib/backend-errors";
import type { BrowserProfile, CookiePasteImportResult } from "@/types";

interface CookieFilesResultProps {
  reports: CookieFileReport[];
  /** Files that were not sent; their rows say why. */
  leftOut: number;
  profiles: BrowserProfile[];
}

const RESULT_PARTS = [
  ["added", "cookies.paste.resultAdded"],
  ["overwritten", "cookies.paste.resultOverwritten"],
  ["deleted", "cookies.paste.resultDeleted"],
  ["skipped", "cookies.paste.resultSkipped"],
] as const satisfies readonly (readonly [
  keyof CookiePasteImportResult,
  string,
])[];

/** What became of every file, the ones that failed first. */
export function CookieFilesResult({
  reports,
  leftOut,
  profiles,
}: CookieFilesResultProps) {
  const { t } = useTranslation();
  const names = new Map(profiles.map((profile) => [profile.id, profile.name]));
  const failed = reports.filter((report) => report.outcome.error !== null);
  const imported = reports.filter((report) => report.outcome.error === null);

  const counts = (result: CookiePasteImportResult) =>
    RESULT_PARTS.filter(([part]) => part === "added" || result[part] > 0)
      .map(([part, label]) => `${t(label)}: ${result[part]}`)
      .join(" · ");

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="space-y-1 text-sm empty:hidden">
        {failed.length > 0 && (
          <p className="text-destructive-text">
            {t("cookieFiles.failed", { count: failed.length })}
          </p>
        )}
        {leftOut > 0 && (
          <p className="text-muted-foreground">
            {t("cookieFiles.leftOut", { count: leftOut })}
          </p>
        )}
      </div>
      <ul className="min-h-0 flex-1 divide-y divide-border overflow-y-auto rounded-md border">
        {[...failed, ...imported].map(({ row, outcome }) => (
          <li
            key={row.id}
            data-slot="cookie-file-result"
            className="flex items-start gap-2 px-3 py-2 text-xs"
          >
            {outcome.error === null ? (
              <LuCircleCheck
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0 text-success-text"
              />
            ) : (
              <LuCircleX
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0 text-destructive-text"
              />
            )}
            <div className="min-w-0 flex-1">
              <p className="truncate font-medium">
                {names.get(outcome.profileId) ?? outcome.profileId}
              </p>
              <p
                className="truncate text-muted-foreground"
                title={row.match.name}
              >
                {row.match.name}
              </p>
            </div>
            <p className="max-w-[55%] text-right">
              {outcome.error !== null ? (
                <span className="text-destructive-text">
                  {translateBackendError(t, outcome.error)}
                </span>
              ) : (
                outcome.result && counts(outcome.result)
              )}
            </p>
          </li>
        ))}
      </ul>
    </div>
  );
}
