import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { LuCircleAlert, LuCircleCheck, LuCopy } from "react-icons/lu";
import { Button } from "@/components/ui/button";
import { Progress } from "@/components/ui/progress";
import { translateBackendError } from "@/lib/backend-errors";
import type { RowNotCreated } from "@/lib/profile-table/outcome";
import type {
  TableCreateResult,
  TableProgress,
} from "@/lib/profile-table/types";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import { issueText, ProblemLine } from "./issue-text";
import { VirtualRows } from "./virtual-rows";

const ROW_HEIGHT = 36;
const GRID =
  "grid grid-cols-[3.25rem_minmax(0,1fr)_minmax(0,2fr)] gap-x-3 px-3 py-2 text-xs";

export function RunStep({
  progress,
  stopping,
}: {
  progress: TableProgress;
  stopping: boolean;
}) {
  const { t } = useTranslation();
  const { done, total } = progress;
  const percent = total > 0 ? Math.round((done / total) * 100) : 0;
  return (
    <div className="grid min-h-0 flex-1 place-items-center">
      <div className="w-full max-w-sm space-y-3 text-center">
        <p role="status" className="text-sm font-medium">
          {stopping
            ? t("profileTable.fromTable.run.stopping")
            : t("templates.progress", { done, total })}
        </p>
        <Progress
          value={percent}
          aria-label={t("profileTable.fromTable.run.title")}
        />
      </div>
    </div>
  );
}

function ReasonRow({
  row,
  name,
  children,
}: {
  row: number;
  name: string;
  children: React.ReactNode;
}) {
  return (
    <div className={GRID}>
      <div role="cell" className="font-mono text-muted-foreground tabular-nums">
        {row}
      </div>
      <div role="cell" className="font-medium break-words">
        {name}
      </div>
      <div role="cell" className="min-w-0 space-y-1">
        {children}
      </div>
    </div>
  );
}

function NotCreated({
  rows,
  failedText,
}: {
  rows: RowNotCreated[];
  failedText: () => string;
}) {
  const { t } = useTranslation();
  const title = t("profileTable.fromTable.result.notCreated", {
    count: rows.length,
  });
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(failedText());
      showSuccessToast(t("profileTable.fromTable.result.copied"), {
        sound: "copy",
      });
    } catch (error) {
      console.error("Failed to copy the rows:", error);
      showErrorToast(t("toasts.error.copyFailed"));
    }
  };
  return (
    <section className="flex min-h-24 flex-col gap-2">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2">
        <h3 className="text-sm font-medium">{title}</h3>
        <Button
          variant="soft"
          size="sm"
          data-slot="table-copy-failed"
          onClick={() => void copy()}
        >
          <LuCopy aria-hidden="true" />
          {t("profileTable.fromTable.result.copyFailed")}
        </Button>
      </div>
      <VirtualRows rows={rows} estimate={ROW_HEIGHT} label={title}>
        {({ row, name, issues, error }) => (
          <ReasonRow row={row} name={name}>
            {issues.map((issue) => (
              <ProblemLine
                key={`${issue.field}-${issue.code}-${issue.params?.url ?? ""}`}
                severity="error"
              >
                {issueText(t, issue, name)}
              </ProblemLine>
            ))}
            {error && (
              <ProblemLine severity="error">
                {translateBackendError(t, error)}
              </ProblemLine>
            )}
            {!error && issues.length === 0 && (
              <span className="text-muted-foreground">
                {t("profileTable.fromTable.result.notReached")}
              </span>
            )}
          </ReasonRow>
        )}
      </VirtualRows>
    </section>
  );
}

export function ResultStep({
  result,
  notCreated,
  failedText,
}: {
  result: TableCreateResult;
  notCreated: RowNotCreated[];
  /** The rows that made no profile, as they were in the table. */
  failedText: () => string;
}) {
  const { t } = useTranslation();
  const remarks = useMemo(
    () => result.created.filter(({ warnings }) => warnings.length > 0),
    [result],
  );
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4">
      <div role="status" className="flex shrink-0 items-start gap-3">
        {result.created.length > 0 ? (
          <LuCircleCheck
            className="size-6 shrink-0 text-success-text"
            aria-hidden="true"
          />
        ) : (
          <LuCircleAlert
            className="size-6 shrink-0 text-warning-text"
            aria-hidden="true"
          />
        )}
        <div className="space-y-1">
          <p data-slot="table-created" className="text-base font-medium">
            {t("profileTable.fromTable.result.created", {
              count: result.created.length,
            })}
          </p>
          {result.cancelled && (
            <p className="text-sm text-muted-foreground">
              {t("profileTable.fromTable.result.stopped")}
            </p>
          )}
        </div>
      </div>
      {notCreated.length > 0 && (
        <NotCreated rows={notCreated} failedText={failedText} />
      )}
      {remarks.length > 0 && (
        <section className="flex min-h-24 flex-col gap-2">
          <h3 className="shrink-0 text-sm font-medium">
            {t("profileTable.fromTable.result.remarks")}
          </h3>
          <VirtualRows
            rows={remarks}
            estimate={ROW_HEIGHT}
            label={t("profileTable.fromTable.result.remarks")}
          >
            {({ row, name, warnings }) => (
              <ReasonRow row={row} name={name}>
                {warnings.map((warning) => (
                  <ProblemLine key={warning} severity="warning">
                    {translateBackendError(t, warning)}
                  </ProblemLine>
                ))}
              </ReasonRow>
            )}
          </VirtualRows>
        </section>
      )}
    </div>
  );
}
