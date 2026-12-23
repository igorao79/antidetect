import type {
  TableCreateResult,
  TableIssue,
  TablePreview,
  TablePreviewRow,
} from "./types";

export interface RowNotCreated {
  row: number;
  name: string;
  /** What the check already said was wrong with it. */
  issues: TableIssue[];
  /** A backend error, or null: nobody got to this row, or `issues` say why. */
  error: string | null;
}

export function hasProblem(row: TablePreviewRow): boolean {
  return row.issues.length > 0;
}

export function rowErrors(row: TablePreviewRow): TableIssue[] {
  return row.issues.filter((issue) => issue.severity === "error");
}

const isProxyError = ({ severity, field }: TableIssue): boolean =>
  severity === "error" && field === "proxy";

/** A row's problems with the dialog's own; a refused proxy says only why. */
function joinedIssues(checked: TableIssue[], own: TableIssue[]): TableIssue[] {
  if (own.some(isProxyError)) {
    return [...checked.filter((issue) => !isProxyError(issue)), ...own];
  }
  return checked.some(isProxyError)
    ? [...checked, ...own.filter(({ field }) => field !== "proxy")]
    : [...checked, ...own];
}

/** The check's answer with the dialog's own remarks on its rows. */
export function withRemarks(
  preview: TablePreview,
  remarks: ReadonlyMap<number, TableIssue[]>,
): TablePreview {
  if (remarks.size === 0) return preview;
  const rows = preview.rows.map((row) => {
    const own = remarks.get(row.row);
    return own ? { ...row, issues: joinedIssues(row.issues, own) } : row;
  });
  return { ...preview, rows };
}

/** The rows that made no profile: left out, failed, or not reached. */
export function rowsNotCreated(
  rows: readonly TablePreviewRow[],
  result: TableCreateResult,
): RowNotCreated[] {
  const created = new Set(result.created.map(({ row }) => row));
  const errors = new Map(result.failed.map(({ row, error }) => [row, error]));
  return rows
    .filter(({ row }) => !created.has(row))
    .map((preview) => {
      const issues = rowErrors(preview);
      const error =
        issues.length > 0 ? null : (errors.get(preview.row) ?? null);
      return { row: preview.row, name: preview.name, issues, error };
    });
}
