import { useId, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { LuCircleAlert, LuInfo, LuSparkles } from "react-icons/lu";
import { AnimatedSwitch } from "@/components/ui/animated-switch";
import { Badge } from "@/components/ui/badge";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  firstFilledRow,
  MAX_COLUMNS,
  TABLE_FIELDS,
} from "@/lib/profile-table/columns";
import {
  type OpenTable,
  withField,
  withHeader,
  withSheet,
} from "@/lib/profile-table/open-table";
import type { TableField, TableSource } from "@/lib/profile-table/types";
import { cn } from "@/lib/utils";

/** Enough to tell what a column holds. */
const SHOWN_ROWS = 20;
const SHOWN_CELL_CHARS = 80;
const SHOWN_KEYS = 10;

/** A list's own line breaks would run its tags together in one line. */
const shownCell = (cell: string, field: TableField): string =>
  (field === "tags" ? cell.trim().replaceAll("\n", " \u00b7 ") : cell).slice(
    0,
    SHOWN_CELL_CHARS,
  );

const PROGRAMS: Record<Exclude<TableSource, "owl">, string> = {
  octo: "Octo Browser",
  dolphin: "Dolphin Anty",
  adspower: "AdsPower",
  gologin: "GoLogin",
};

/** A separator stands before these: nothing chosen, and a proxy's parts. */
const GROUP_STARTS: ReadonlySet<TableField> = new Set(["name", "proxyType"]);

function FieldSelect({
  column,
  field,
  onChange,
}: {
  column: number;
  field: TableField;
  onChange: (field: TableField) => void;
}) {
  const { t } = useTranslation();
  return (
    <Select
      value={field}
      onValueChange={(value) => onChange(value as TableField)}
    >
      <SelectTrigger
        variant="soft"
        size="sm"
        data-slot="table-field"
        data-column={column}
        aria-label={t("profileTable.fromTable.columns.field", {
          n: column + 1,
        })}
        className={cn(
          "w-full text-xs",
          field === "skip"
            ? "font-normal text-muted-foreground"
            : "bg-primary/10 font-medium dark:bg-primary/10",
        )}
      >
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {TABLE_FIELDS.flatMap((option) => [
          GROUP_STARTS.has(option) && (
            <SelectSeparator key={`before-${option}`} />
          ),
          <SelectItem key={option} value={option} className="text-xs">
            {t(`profileTable.fromTable.fields.${option}`)}
          </SelectItem>,
        ])}
      </SelectContent>
    </Select>
  );
}

function Warning({ slot, children }: { slot: string; children: string }) {
  return (
    <p
      role="alert"
      data-slot={slot}
      className="flex items-start gap-2 text-sm text-warning-text"
    >
      <LuCircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
      {children}
    </p>
  );
}

/** What of the source is not in the table below, said before anyone looks. */
function LeftOut({
  table: { leftOutKeys, leftOutColumns },
}: {
  table: OpenTable;
}) {
  const { t } = useTranslation();
  const names = [
    ...leftOutKeys.slice(0, SHOWN_KEYS),
    ...(leftOutKeys.length > SHOWN_KEYS ? ["\u2026"] : []),
  ].join(", ");
  return (
    <>
      {leftOutKeys.length > 0 && (
        <Warning slot="table-left-out-keys">
          {t("profileTable.fromTable.columns.leftOutKeys", { names })}
        </Warning>
      )}
      {leftOutColumns > 0 && (
        <Warning slot="table-left-out-columns">
          {t("profileTable.fromTable.columns.leftOutColumns", {
            count: leftOutColumns,
            max: MAX_COLUMNS,
          })}
        </Warning>
      )}
    </>
  );
}

function Notes({
  mapping,
  incompleteCount,
}: {
  mapping: TableField[];
  /** How many profiles an export that was broken off holds; null when whole. */
  incompleteCount: number | null;
}) {
  const { t } = useTranslation();
  const isNothingChosen = mapping.every(
    (field) => field === "skip" || field === "accountPassword",
  );
  const notes = [
    mapping.includes("accountLogin") &&
      t("profileTable.fromTable.columns.login"),
    mapping.includes("accountPassword") &&
      t("profileTable.fromTable.columns.password"),
  ].filter((note) => note !== false);
  return (
    <>
      {incompleteCount !== null && (
        <Warning slot="table-incomplete">
          {t("profileTable.fromTable.columns.incomplete", {
            count: incompleteCount,
          })}
        </Warning>
      )}
      {isNothingChosen && (
        <Warning slot="table-none-chosen">
          {t("profileTable.fromTable.columns.noneChosen")}
        </Warning>
      )}
      {notes.map((note) => (
        <p
          key={note}
          className="flex items-start gap-2 text-xs text-muted-foreground"
        >
          <LuInfo className="mt-px size-3.5 shrink-0" aria-hidden="true" />
          {note}
        </p>
      ))}
    </>
  );
}

function Toolbar({
  table,
  onChange,
}: {
  table: OpenTable;
  onChange: (table: OpenTable) => void;
}) {
  const { t } = useTranslation();
  const headerId = useId();
  return (
    <div className="flex min-h-8 flex-wrap items-center gap-x-4 gap-y-2">
      {table.source && table.source !== "owl" && (
        <Badge variant="soft" data-slot="table-source">
          <LuSparkles aria-hidden="true" />
          {t("profileTable.fromTable.columns.recognised", {
            program: PROGRAMS[table.source],
          })}
        </Badge>
      )}
      {table.sheets.length > 1 && (
        <Select
          value={String(table.sheet)}
          onValueChange={(sheet) => onChange(withSheet(table, Number(sheet)))}
        >
          <SelectTrigger
            variant="soft"
            size="sm"
            data-slot="table-sheet"
            aria-label={t("profileTable.fromTable.columns.sheet")}
            className="max-w-56 text-xs"
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {table.sheets.map((sheet, index) => (
              <SelectItem key={index} value={String(index)} className="text-xs">
                {sheet.name ??
                  t("profileTable.fromTable.columns.sheetNumber", {
                    n: index + 1,
                  })}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      {!table.headerIsAdded && (
        <div className="ml-auto flex items-center gap-2">
          <Label htmlFor={headerId} className="text-xs font-normal">
            {t("profileTable.fromTable.columns.header")}
          </Label>
          <AnimatedSwitch
            id={headerId}
            data-slot="table-has-header"
            checked={table.hasHeader}
            onCheckedChange={(checked) => onChange(withHeader(table, checked))}
          />
        </div>
      )}
    </div>
  );
}

export function ColumnsStep({
  table,
  onChange,
}: {
  table: OpenTable;
  onChange: (table: OpenTable) => void;
}) {
  const { t } = useTranslation();
  const { hasHeader, headerIsAdded, mapping } = table;
  const { rows } = table.sheets[table.sheet];
  const { header, filled } = useMemo(() => {
    const first = hasHeader ? firstFilledRow(rows) : -1;
    return {
      header: first < 0 ? null : rows[first],
      filled: rows
        .map((cells, index) => ({ cells, index }))
        .filter(
          ({ cells, index }) =>
            index > first && cells.some((cell) => cell.trim() !== ""),
        ),
    };
  }, [rows, hasHeader]);
  const more = filled.length - SHOWN_ROWS;

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <Toolbar table={table} onChange={onChange} />
      <LeftOut table={table} />
      <div
        // biome-ignore lint/a11y/noNoninteractiveTabindex: a scrolled area the keyboard has to reach
        tabIndex={0}
        role="region"
        aria-label={t("profileTable.fromTable.source.label")}
        className="min-h-0 flex-1 overflow-auto rounded-lg border outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
      >
        <table className="min-w-full border-separate border-spacing-0 text-xs">
          <thead className="sticky top-0 z-10 bg-background">
            <tr>
              <th className="sticky left-0 z-20 w-12 border-b bg-background px-2 text-left font-normal text-muted-foreground">
                {t("profileTable.fromTable.columns.row")}
              </th>
              {mapping.map((field, column) => (
                <th
                  key={column}
                  className="min-w-40 border-b p-1.5 text-left align-top font-normal"
                >
                  <FieldSelect
                    column={column}
                    field={field}
                    onChange={(next) =>
                      onChange(withField(table, column, next))
                    }
                  />
                  {header && (
                    <span className="mt-1 block max-w-56 truncate px-3 text-muted-foreground">
                      {header[column]?.trim() || "\u00a0"}
                    </span>
                  )}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {filled.slice(0, SHOWN_ROWS).map(({ cells, index }) => (
              <tr key={index}>
                <td className="sticky left-0 bg-background px-2 py-1.5 font-mono text-muted-foreground tabular-nums">
                  {headerIsAdded ? index : index + 1}
                </td>
                {mapping.map((field, column) => (
                  <td
                    key={column}
                    className={cn(
                      "max-w-56 truncate px-4.5 py-1.5",
                      field === "skip" || field === "accountPassword"
                        ? "text-muted-foreground/60"
                        : "text-foreground",
                    )}
                  >
                    {shownCell(cells[column] ?? "", field)}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
        {more > 0 && (
          <p className="sticky left-0 w-fit px-2 py-2 text-xs text-muted-foreground">
            {t("profileTable.fromTable.columns.more", { count: more })}
          </p>
        )}
      </div>
      <Notes
        mapping={mapping}
        incompleteCount={table.isIncomplete ? filled.length : null}
      />
    </div>
  );
}
