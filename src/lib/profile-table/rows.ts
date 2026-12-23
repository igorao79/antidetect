import { firstFilledRow, isEmptyRow } from "./columns";
import { type ProxyCells, readProxy } from "./proxy-cells";
import type { TableField, TableIssue, TableRow } from "./types";

export interface TableToRead {
  rows: readonly string[][];
  mapping: readonly TableField[];
  hasHeader: boolean;
  /** The header was made for a converted file, so its records count from 1. */
  headerIsAdded?: boolean;
  /** The line an account's login makes in the note. */
  loginNote: (login: string) => string;
  /** What the stored proxies are called, for one called "None" or "NO". */
  storedNames?: ReadonlySet<string>;
}

/** A comma or a semicolon ends an address only when another one follows. */
const START_URL_BREAK =
  /\s+|[,;](?=\s*(?:[a-z][a-z0-9+.-]*:|(?:[a-z0-9-]+\.)+[a-z]{2,}))/i;

/** Owl's export puts one before a cell a spreadsheet would run as a formula. */
const FORMULA_GUARD = /^'(?=[=+\-@\t\r])/;

const oneLine = (text: string) => text.replace(/\s+/g, " ").trim();

function unique(values: string[]): string[] {
  return [...new Set(values.map((value) => value.trim()).filter(Boolean))];
}

export function splitTags(text: string): string[] {
  return unique(text.split(/[,;\n]/));
}

/** A converted file's list with a line for each tag keeps their commas. */
function tagsOf(cells: string[], isConverted: boolean): string[] {
  return unique(
    cells.flatMap((cell) =>
      isConverted && cell.includes("\n") ? cell.split("\n") : splitTags(cell),
    ),
  );
}

function splitStartUrls(text: string): string[] {
  return unique(
    text.split(START_URL_BREAK).map((url) => url.replace(/[,;]+$/, "")),
  );
}

/** Drops what a row does not hold, so the backend sees only what was given. */
function withoutEmpty(row: TableRow): TableRow {
  return Object.fromEntries(
    Object.entries(row).filter(
      ([, value]) => value !== undefined && value !== "" && value.length !== 0,
    ),
  ) as unknown as TableRow;
}

type CellsTable = Pick<TableToRead, "mapping" | "headerIsAdded">;

/** The cells of one row by what they hold. */
function cellsByField(
  cells: readonly string[],
  { mapping, headerIsAdded }: CellsTable,
) {
  const plain = (cell = "") =>
    headerIsAdded ? cell : cell.replace(FORMULA_GUARD, "");
  const rawOf = (field: TableField) =>
    mapping
      .map((mapped, index) => (mapped === field ? plain(cells[index]) : ""))
      .filter((cell) => cell.trim() !== "");
  const textOf = (field: TableField) => (rawOf(field)[0] ?? "").trim();
  return { rawOf, textOf };
}

type TextOf = ReturnType<typeof cellsByField>["textOf"];

function proxyCells(textOf: TextOf): ProxyCells {
  return {
    proxy: textOf("proxy"),
    type: textOf("proxyType"),
    host: textOf("proxyHost"),
    port: textOf("proxyPort"),
    user: textOf("proxyUser"),
    password: textOf("proxyPassword"),
    name: textOf("proxyName"),
  };
}

function readRow(
  cells: readonly string[],
  row: number,
  table: TableToRead,
): TableRow {
  const { rawOf, textOf } = cellsByField(cells, table);
  const login = textOf("accountLogin");
  const proxy = readProxy(proxyCells(textOf), table.storedNames).line;
  return withoutEmpty({
    row,
    name: oneLine(textOf("name")),
    proxy,
    proxyName: proxy && oneLine(textOf("proxyName")),
    rotationUrl: textOf("rotationUrl"),
    // Untrimmed: a cookie line may end in an empty value after its last tab.
    cookies: rawOf("cookies")[0],
    note: [
      ...rawOf("note").map((note) => note.trim()),
      ...(login ? [table.loginNote(login)] : []),
    ].join("\n"),
    tags: tagsOf(rawOf("tags"), table.headerIsAdded ?? false),
    group: oneLine(textOf("group")),
    status: oneLine(textOf("status")),
    startUrls: splitStartUrls(rawOf("startUrls").join("\n")),
    totp: textOf("totp"),
    language: textOf("language"),
  });
}

/** The rows below the header that hold anything, with their line numbers. */
function filledRows({
  rows,
  hasHeader,
  headerIsAdded,
}: Pick<TableToRead, "rows" | "hasHeader" | "headerIsAdded">) {
  const header = hasHeader ? firstFilledRow(rows) : -1;
  const offset = headerIsAdded ? 0 : 1;
  return rows
    .map((cells, index) => ({ cells, index, row: index + offset }))
    .filter(({ cells, index }) => index > header && !isEmptyRow(cells));
}

/** The profiles a table describes, without the rows that say nothing. */
export function toTableRows(table: TableToRead): TableRow[] {
  return filledRows(table)
    .map(({ cells, row }) => readRow(cells, row, table))
    .filter((row) => Object.keys(row).length > 1);
}

/** A long number as a spreadsheet shortens it: the other digits are gone. */
const SHORTENED_NUMBER = /^[+-]?\d(?:[.,]\d+)?E\+\d+$/i;

/** The field of the profile a column ends up in, or null when it is left out. */
function profileField(field: TableField): keyof TableRow | null {
  if (field === "skip" || field === "accountPassword") return null;
  if (field === "accountLogin") return "note";
  if (field === "proxyName") return field;
  return field.startsWith("proxy") ? "proxy" : (field as keyof TableRow);
}

function shortenedNumbers(
  cells: readonly string[],
  mapping: readonly TableField[],
): TableIssue[] {
  return mapping.flatMap((mapped, index) => {
    const field = profileField(mapped);
    const value = (cells[index] ?? "").trim();
    return field && SHORTENED_NUMBER.test(value)
      ? [{ severity: "warning", field, code: "DIGITS_LOST", params: { value } }]
      : [];
  });
}

/**
 * What only the cells tell: the check gets one proxy line and cannot see what
 * it was put together from.
 */
export function tableRemarks(
  table: Omit<TableToRead, "loginNote">,
): Map<number, TableIssue[]> {
  return new Map(
    filledRows(table)
      .map(({ cells, row }): [number, TableIssue[]] => {
        const { textOf } = cellsByField(cells, table);
        const { issues } = readProxy(proxyCells(textOf), table.storedNames);
        return [row, [...issues, ...shortenedNumbers(cells, table.mapping)]];
      })
      .filter(([, issues]) => issues.length > 0),
  );
}

function tabCell(cell: string): string {
  return /["\t\r\n]/.test(cell) ? `"${cell.replaceAll('"', '""')}"` : cell;
}

/**
 * The given rows as they were in the source, tab-separated under their header,
 * to be corrected and pasted again.
 */
export function rowsAsText(
  table: Pick<TableToRead, "rows" | "hasHeader" | "headerIsAdded">,
  rowNumbers: readonly number[],
): string {
  const { rows, hasHeader, headerIsAdded } = table;
  const offset = headerIsAdded ? 0 : 1;
  const header = hasHeader ? [rows[firstFilledRow(rows)]] : [];
  return [...header, ...rowNumbers.map((row) => rows[row - offset])]
    .filter((cells) => cells !== undefined)
    .map((cells) => cells.map(tabCell).join("\t"))
    .join("\n");
}
