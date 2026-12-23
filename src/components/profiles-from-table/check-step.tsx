import { memo, type ReactNode, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuCircleAlert, LuLoaderCircle } from "react-icons/lu";
import { optionPill } from "@/components/create-profile-dialog";
import { hasProblem } from "@/lib/profile-table/outcome";
import { splitTags } from "@/lib/profile-table/rows";
import type {
  TablePreview,
  TablePreviewRow,
  TableRow,
} from "@/lib/profile-table/types";
import { isXrayProxyType, proxyProtocolToken } from "@/lib/proxy-string";
import { cn } from "@/lib/utils";
import { issueText, ProblemLine } from "./issue-text";
import { VirtualRows } from "./virtual-rows";

const ROW_HEIGHT = 48;
const GRID =
  "grid grid-cols-[3.25rem_minmax(0,1.1fr)_minmax(0,1.4fr)_minmax(0,0.9fr)_minmax(0,0.9fr)_5rem_minmax(0,1.9fr)] gap-x-3 px-3";
const NOTHING = "\u2014";

function Cell({
  children,
  className,
}: {
  children?: ReactNode;
  className?: string;
}) {
  return (
    <div role="cell" className={cn("min-w-0", className)}>
      {children ?? (
        <span className="text-muted-foreground/60" aria-hidden="true">
          {NOTHING}
        </span>
      )}
    </div>
  );
}

function Heading() {
  const { t } = useTranslation();
  const labels = [
    ["row", t("profileTable.fromTable.columns.row")],
    ["name", t("profileTable.fromTable.fields.name")],
    ["proxy", t("profileTable.fromTable.fields.proxy")],
    ["group", t("profileTable.fromTable.fields.group")],
    ["tags", t("profileTable.fromTable.fields.tags")],
    ["cookies", t("profileTable.fromTable.fields.cookies")],
    ["problems", t("profileTable.fromTable.check.problems")],
  ];
  return (
    // biome-ignore lint/a11y/useFocusableInteractive: a table to read, not a grid to operate
    <div
      role="row"
      className={cn(
        GRID,
        "sticky top-0 z-10 border-b bg-background py-2 text-xs text-muted-foreground",
      )}
    >
      {labels.map(([key, label]) => (
        // biome-ignore lint/a11y/useFocusableInteractive: a table to read, not a grid to operate
        <div key={key} role="columnheader" className="truncate">
          {label}
        </div>
      ))}
    </div>
  );
}

/**
 * How the proxy was read: its type, its address, and whether a login goes with
 * it, so that columns taken wrongly are seen before any profile is made.
 */
function ProxyReading({
  proxy,
}: {
  proxy: NonNullable<TablePreviewRow["proxy"]>;
}) {
  const { t } = useTranslation();
  const { name, address, proxyType, hasLogin } = proxy;
  return (
    <>
      <span className="block truncate" title={name}>
        {name}
      </span>
      <span className="flex flex-wrap gap-x-2 text-muted-foreground">
        <span data-slot="table-proxy-type" className="whitespace-nowrap">
          {proxyProtocolToken(proxyType).toUpperCase()}
        </span>
        {address !== name && (
          <span className="max-w-full truncate" title={address}>
            {address}
          </span>
        )}
        {/* A share link carries a key of its own instead of a login. */}
        {!isXrayProxyType(proxyType) && (
          <span
            data-slot="table-proxy-login"
            className={cn("whitespace-nowrap", !hasLogin && "text-foreground")}
          >
            {hasLogin
              ? t("profileTable.fromTable.check.withLogin")
              : t("profileTable.fromTable.check.withoutLogin")}
          </span>
        )}
      </span>
    </>
  );
}

const NO_TAGS: string[] = [];

/** Remembered, as scrolling asks for every row on screen again. */
const PreviewRow = memo(function PreviewRow({
  row,
  tags,
}: {
  row: TablePreviewRow;
  tags: string[];
}) {
  const { t } = useTranslation();
  const { proxy, group, cookies, issues } = row;
  return (
    <div className={cn(GRID, "items-start py-2 text-xs")}>
      <Cell className="font-mono text-muted-foreground tabular-nums">
        {row.row}
      </Cell>
      <Cell className="font-medium break-words">{row.name}</Cell>
      <Cell>{proxy && <ProxyReading proxy={proxy} />}</Cell>
      <Cell>
        {group && (
          <>
            <span className="block truncate" title={group.name}>
              {group.name}
            </span>
            {group.isNew && (
              <span className="block text-muted-foreground">
                {t("profileTable.fromTable.check.newGroup")}
              </span>
            )}
          </>
        )}
      </Cell>
      <Cell>
        {tags.length > 0 ? (
          <span className="line-clamp-2" title={tags.join(", ")}>
            {tags.join(", ")}
          </span>
        ) : null}
      </Cell>
      <Cell>
        {cookies && (
          <>
            <span className="tabular-nums">{cookies.count}</span>
            {cookies.expired > 0 && (
              <span className="block text-muted-foreground">
                {t("profileTable.fromTable.check.expired", {
                  count: cookies.expired,
                })}
              </span>
            )}
          </>
        )}
      </Cell>
      <Cell className="space-y-1">
        {issues.length > 0
          ? issues.map((issue) => (
              <ProblemLine
                key={[
                  issue.field,
                  issue.code,
                  ...Object.values(issue.params ?? {}),
                ].join("-")}
                severity={issue.severity}
              >
                {issueText(t, issue, row.name)}
              </ProblemLine>
            ))
          : null}
      </Cell>
    </div>
  );
});

/** The tags each row's profile gets: its own, then those for all. */
function useRowTags(rows: TableRow[], sharedTags: string) {
  return useMemo(() => {
    const shared = splitTags(sharedTags);
    return new Map(
      rows.map(({ row, tags = [] }) => [
        row,
        [...new Set([...tags, ...shared])],
      ]),
    );
  }, [rows, sharedTags]);
}

export function CheckStep({
  rows,
  sharedTags,
  preview,
  checking,
  error,
  children,
}: {
  rows: TableRow[];
  sharedTags: string;
  preview: TablePreview | null;
  checking: boolean;
  error: string | null;
  /** The settings for all rows, above the list. */
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const [isFiltered, setIsFiltered] = useState(false);
  const tagsByRow = useRowTags(rows, sharedTags);
  const problems = useMemo(
    () => preview?.rows.filter(hasProblem) ?? [],
    [preview],
  );
  const shown = isFiltered ? problems : (preview?.rows ?? []);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      {children}
      <div className="flex min-h-8 shrink-0 flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {preview && preview.newProxies > 0 && (
          <span>
            {t("profileTable.fromTable.check.newProxies", {
              count: preview.newProxies,
            })}
          </span>
        )}
        {preview && preview.newGroups > 0 && (
          <span>
            {t("profileTable.fromTable.check.newGroups", {
              count: preview.newGroups,
            })}
          </span>
        )}
        {checking && (
          <span role="status" className="flex items-center gap-1.5">
            <LuLoaderCircle
              className="size-3.5 animate-spin"
              aria-hidden="true"
            />
            {t("profileTable.fromTable.check.checking")}
          </span>
        )}
        {preview && (
          <button
            type="button"
            data-slot="table-only-problems"
            aria-pressed={isFiltered}
            className={cn(optionPill(isFiltered), "ml-auto h-7 text-xs")}
            onClick={() => setIsFiltered((current) => !current)}
          >
            {t("profileTable.fromTable.check.onlyProblems", {
              n: problems.length,
            })}
          </button>
        )}
      </div>
      {error && (
        <p
          role="alert"
          className="flex items-start gap-2 text-sm text-destructive-text"
        >
          <LuCircleAlert
            className="mt-0.5 size-4 shrink-0"
            aria-hidden="true"
          />
          {error}
        </p>
      )}
      {preview &&
        (shown.length > 0 ? (
          <VirtualRows
            rows={shown}
            estimate={ROW_HEIGHT}
            label={t("profileTable.fromTable.title")}
            header={<Heading />}
            className="flex-1"
          >
            {(row) => (
              <PreviewRow row={row} tags={tagsByRow.get(row.row) ?? NO_TAGS} />
            )}
          </VirtualRows>
        ) : (
          <p className="grid flex-1 place-items-center rounded-lg border text-sm text-muted-foreground">
            {t("profileTable.fromTable.check.noProblems")}
          </p>
        ))}
    </div>
  );
}
