"use client";

import { memo, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { LuTriangleAlert } from "react-icons/lu";
import { CookieFileProfilePicker } from "@/components/cookie-file-profile-picker";
import { IssueRow } from "@/components/cookie-paste-panel";
import { Button } from "@/components/ui/button";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { translateBackendError } from "@/lib/backend-errors";
import {
  type CookieFileProblem,
  type CookieFileRow,
  isWarning,
  problemsOf,
  profileOf,
  type RowSurroundings,
} from "@/lib/cookie-files";
import { cn } from "@/lib/utils";
import type { BrowserProfile, CookieFileIssue } from "@/types";

/** Sites named in the tooltip of a row. */
const LISTED_SITES = 20;

interface CookieFilesTableProps {
  rows: CookieFileRow[];
  around: RowSurroundings;
  profiles: BrowserProfile[];
  /** The profiles the import is for, or null for all of them. */
  profileIds: string[] | null;
  disabled: boolean;
  blockerOf: (profileId: string) => string | null;
  onChoose: (rowId: string, profileId: string | null) => void;
}

/** One line per file: the profile it goes to and what is inside. */
export function CookieFilesTable({
  rows,
  around,
  profiles,
  profileIds,
  disabled,
  blockerOf,
  onChoose,
}: CookieFilesTableProps) {
  const { t } = useTranslation();
  const selected = useMemo(
    () => (profileIds === null ? null : new Set(profileIds)),
    [profileIds],
  );
  return (
    <Table
      containerClassName="min-h-40 flex-1 overflow-y-auto rounded-md border"
      className="table-fixed text-xs"
    >
      <TableHeader className="sticky top-0 z-10 bg-background">
        <TableRow>
          <TableHead className="w-[23%]">
            {t("cookieFiles.columns.file")}
          </TableHead>
          <TableHead className="w-[25%]">
            {t("cookieFiles.columns.profile")}
          </TableHead>
          <TableHead className="w-[11%]">
            {t("cookieFiles.columns.cookies")}
          </TableHead>
          <TableHead className="w-[16%]">
            {t("cookieFiles.columns.sites")}
          </TableHead>
          <TableHead>{t("cookieFiles.columns.problems")}</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {rows.map((row) => {
          const profileId = profileOf(row, around.choices);
          const problems = problemsOf(row, around);
          return (
            <FileRow
              key={row.id}
              row={row}
              profileId={profileId}
              skipped={around.choices[row.id] === null}
              problems={problems.join(" ")}
              blocker={
                profileId && problems.includes("blocked")
                  ? blockerOf(profileId)
                  : null
              }
              profiles={profiles}
              selected={selected}
              disabled={disabled}
              onChoose={onChoose}
            />
          );
        })}
      </TableBody>
    </Table>
  );
}

interface FileRowProps {
  row: CookieFileRow;
  profileId: string | null;
  skipped: boolean;
  /** The `CookieFileProblem`s joined by spaces, so equal ones stay equal. */
  problems: string;
  /** Why the chosen profile takes no cookies now. */
  blocker: string | null;
  profiles: BrowserProfile[];
  selected: ReadonlySet<string> | null;
  disabled: boolean;
  onChoose: (rowId: string, profileId: string | null) => void;
}

const FileRow = memo(function FileRow({
  row,
  profileId,
  skipped,
  problems,
  blocker,
  profiles,
  selected,
  disabled,
  onChoose,
}: FileRowProps) {
  const { t } = useTranslation();
  const { match } = row;
  const notes = match.issues.filter((issue) => issue.severity !== "info");
  const listed = problems.split(" ").filter(Boolean) as CookieFileProblem[];
  return (
    <TableRow
      data-slot="cookie-file-row"
      className={cn(skipped && "text-muted-foreground")}
    >
      <TableCell className="whitespace-normal" title={match.name}>
        <span className="line-clamp-2 break-words">{match.name}</span>
      </TableCell>
      <TableCell>
        <CookieFileProfilePicker
          profiles={profiles}
          selected={selected}
          candidates={match.candidates}
          value={profileId}
          skipped={skipped}
          disabled={disabled || match.cookies === 0}
          fileName={match.name}
          onChange={(chosen) => onChoose(row.id, chosen)}
        />
      </TableCell>
      <TableCell className="tabular-nums">
        {match.cookies}
        {match.expired > 0 && (
          <span className="block font-sans text-muted-foreground">
            {t("cookieFiles.expired", { count: match.expired })}
          </span>
        )}
      </TableCell>
      <TableCell title={match.sites.slice(0, LISTED_SITES).join(", ")}>
        <span className="flex min-w-0 gap-1">
          <span className="truncate">{match.sites[0]}</span>
          {match.sites.length > 1 && (
            <span className="shrink-0 text-muted-foreground">
              +{match.sites.length - 1}
            </span>
          )}
        </span>
      </TableCell>
      <TableCell className="space-y-1 whitespace-normal">
        {listed.map((problem) => (
          <p
            key={problem}
            data-slot="cookie-file-problem"
            className={cn(
              isWarning(problem)
                ? "text-warning-text"
                : "text-destructive-text",
            )}
          >
            {problem === "blocked"
              ? translateBackendError(t, blocker)
              : t(`cookieFiles.problem.${problem}`)}
          </p>
        ))}
        {listed.includes("similarName") && (
          <Button
            size="sm"
            variant="soft"
            className="h-6 px-2 text-xs"
            disabled={disabled}
            aria-label={t("cookieFiles.acceptFor", { name: match.name })}
            onClick={() => onChoose(row.id, profileId)}
          >
            {t("cookieFiles.accept")}
          </Button>
        )}
        {notes.length > 0 && <Notes notes={notes} />}
      </TableCell>
    </TableRow>
  );
});

function Notes({ notes }: { notes: CookieFileIssue[] }) {
  const { t } = useTranslation();
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          className="inline-flex items-center gap-1 rounded-sm text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-primary/40"
        >
          <LuTriangleAlert aria-hidden="true" className="size-3" />
          {t("cookieFiles.notes", { count: notes.length })}
        </button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80 space-y-1.5 p-3">
        {notes.map((issue) => (
          <div key={issue.code} className="flex items-start gap-2">
            <div className="min-w-0 flex-1 break-words">
              <IssueRow issue={issue} />
            </div>
            {issue.count > 1 && (
              <span className="shrink-0 text-xs text-muted-foreground tabular-nums">
                ×{issue.count}
              </span>
            )}
          </div>
        ))}
      </PopoverContent>
    </Popover>
  );
}
