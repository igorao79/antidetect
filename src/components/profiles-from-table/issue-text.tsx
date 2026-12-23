import type { TFunction } from "i18next";
import { LuCircleX, LuTriangleAlert } from "react-icons/lu";
import type { TableIssue } from "@/lib/profile-table/types";
import { cn } from "@/lib/utils";

export function issueText(t: TFunction, issue: TableIssue, name: string) {
  return t(`profileTable.issues.${issue.code}`, { ...issue.params, name });
}

/** One problem in words; an error and a warning differ in shape as in colour. */
export function ProblemLine({
  severity,
  children,
}: {
  severity: TableIssue["severity"];
  children: React.ReactNode;
}) {
  const isError = severity === "error";
  const Icon = isError ? LuCircleX : LuTriangleAlert;
  return (
    <span
      data-severity={severity}
      className={cn(
        "flex items-start gap-1.5",
        isError ? "text-destructive-text" : "text-warning-text",
      )}
    >
      <Icon className="mt-px size-3.5 shrink-0" aria-hidden="true" />
      <span className="min-w-0 break-words">{children}</span>
    </span>
  );
}
