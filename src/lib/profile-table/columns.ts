import { recogniseSource } from "./aliases";
import { cellKind, isAddress, isLoginPair, isMailLogin, isPort } from "./cells";
import { type CellsOf, fieldsOfHeader } from "./header-fields";
import { isAddressOnly } from "./proxy-cells";
import { tellsProtocol } from "./proxy-protocol";
import type { TableField, TableSource } from "./types";

/** Every field a column can be given, in the order the list shows them. */
export const TABLE_FIELDS: readonly TableField[] = [
  "skip",
  "name",
  "proxy",
  "proxyName",
  "rotationUrl",
  "cookies",
  "note",
  "tags",
  "group",
  "status",
  "startUrls",
  "totp",
  "language",
  "accountLogin",
  "accountPassword",
  "proxyType",
  "proxyHost",
  "proxyPort",
  "proxyUser",
  "proxyPassword",
];

/** Fields that several columns can fill together. */
const REPEATABLE: ReadonlySet<TableField> = new Set([
  "skip",
  "note",
  "tags",
  "startUrls",
]);

const SAMPLE_ROWS = 50;
/** A sheet may be 16,384 columns wide; nobody describes a profile with these. */
export const MAX_COLUMNS = 200;
/** Longer text is a note or a blob, not what a person calls a profile. */
const MAX_NAME_LENGTH = 100;

export interface DetectedColumns {
  hasHeader: boolean;
  mapping: TableField[];
  source: TableSource | null;
}

export function isEmptyRow(row: readonly string[]): boolean {
  return row.every((cell) => cell.trim() === "");
}

/** The first row that holds anything, or -1. */
export function firstFilledRow(rows: readonly string[][]): number {
  return rows.findIndex((row) => !isEmptyRow(row));
}

/** The columns up to the last one that holds anything. */
export function filledWidth(rows: readonly string[][]): number {
  return rows.reduce(
    (widest, row) =>
      Math.max(widest, row.findLastIndex((cell) => cell.trim() !== "") + 1),
    0,
  );
}

/** The columns that are read and shown. */
export function columnCount(rows: readonly string[][]): number {
  return Math.min(filledWidth(rows), MAX_COLUMNS);
}

/** The filled cells of a column. */
function filledCells(rows: readonly string[][], column: number): string[] {
  return rows.map((row) => (row[column] ?? "").trim()).filter(Boolean);
}

function mostly(cells: string[], test: (cell: string) => boolean): boolean {
  return cells.length > 0 && cells.filter(test).length * 2 > cells.length;
}

function fieldByContent(cells: string[]): TableField | null {
  const kinds = cells.map(cellKind);
  const candidates = [...new Set(kinds)].filter((kind) => kind !== null);
  return (
    candidates.find(
      (kind) => kinds.filter((k) => k === kind).length * 2 > cells.length,
    ) ?? null
  );
}

/** Keeps the first column of each field, except where several add up. */
function withoutRepeats(mapping: TableField[]): TableField[] {
  return mapping.map((field, index) =>
    REPEATABLE.has(field) || mapping.indexOf(field) === index ? field : "skip",
  );
}

type Fields = (TableField | null)[];

/** The fields with others given from one column on. */
const given = (fields: Fields, from: number, ...added: TableField[]): Fields =>
  fields.map((field, index) => added[index - from] ?? field);

/** Mostly single words in Latin: notes, tags and names are no logins. */
const holdsLogins = (cells: string[]): boolean =>
  mostly(cells, (cell) => !/[\s,#]|[^ -~]/.test(cell)) &&
  !mostly(cells, isMailLogin);
/** One odd cell does not decide, but a column of tags has `#` at the start. */
const holdsPasswords = (cells: string[]): boolean =>
  mostly(cells, (cell) => !/[\s,]|^#/.test(cell));

const isWord = (cell: string) => /^(?:\p{Lu}?\p{Ll}+|\p{Lu}+)$/u.test(cell);
/** Also a date, a price or a time. */
const isNumber = (cell: string) => /^[+\d][\d.,:/-]*$/.test(cell);

/**
 * Whether two columns after an address are its login and password. Nothing
 * says so without a header, and "Berlin, active" stands there as well. A
 * proxy's password is hardly ever a plain word, and a word with a number is
 * a city with a year.
 */
function areLogins(users: string[], passwords: string[]): boolean {
  const isDescription =
    mostly(passwords, isWord) ||
    (mostly(users, isWord) && mostly(passwords, isNumber));
  return holdsLogins(users) && holdsPasswords(passwords) && !isDescription;
}

/** Where the proxy's address is: a column for each part, or `host:port`. */
function addressFields(columns: string[][], known: Fields): Fields {
  const host = columns.findIndex(
    (cells, index) =>
      known[index] === null &&
      mostly(cells, isAddress) &&
      mostly(columns[index + 1] ?? [], isPort),
  );
  return host < 0 ? known : given(known, host, "proxyHost", "proxyPort");
}

/** The type stands right before the proxy or right after its address. */
function withType(columns: string[][], fields: Fields): Fields {
  if (fields.includes("proxyType")) return fields;
  const isProxy = (index: number) =>
    ["proxy", "proxyHost", "proxyPort"].includes(fields[index] ?? "");
  const type = columns.findIndex(
    (cells, index) =>
      fields[index] === null &&
      (isProxy(index - 1) || isProxy(index + 1)) &&
      mostly(cells, tellsProtocol),
  );
  return type < 0 ? fields : given(fields, type, "proxyType");
}

/**
 * The login right after an address that has none: `user:pass` in one column,
 * or one in each of two. A mail address is an account's login.
 */
function withLogin(columns: string[][], fields: Fields): Fields {
  const port = fields.indexOf("proxyPort");
  const address =
    port >= 0
      ? port
      : columns.findIndex(
          (cells, index) =>
            fields[index] === "proxy" && mostly(cells, isAddressOnly),
        );
  if (address < 0) return fields;
  const user = address + (fields[address + 1] === "proxyType" ? 2 : 1);
  const [users = [], passwords = []] = columns.slice(user, user + 2);
  if (fields[user] !== null || mostly(users, isMailLogin)) return fields;
  if (mostly(users, isLoginPair)) return given(fields, user, "proxyUser");
  return fields[user + 1] === null && areLogins(users, passwords)
    ? given(fields, user, "proxyUser", "proxyPassword")
    : fields;
}

function mapByContent(columns: string[][]): TableField[] {
  const known = addressFields(columns, columns.map(fieldByContent));
  const fields = withLogin(columns, withType(columns, known));
  const hasProxy = fields.includes("proxy") || fields.includes("proxyHost");
  const name = columns.findIndex(
    (cells, index) =>
      fields[index] === null &&
      mostly(cells, (cell) => cell.length <= MAX_NAME_LENGTH) &&
      // An account's `login:password` in a list with proxies names nothing.
      !(hasProxy && mostly(cells, isLoginPair)),
  );
  return fields.map((field, index) =>
    index === name ? "name" : (field ?? "skip"),
  );
}

/** The columns under a header: by its names, then by what the rest hold. */
function mapByHeader(
  columns: string[][],
  header: readonly string[],
  cellsOf: CellsOf,
  source?: TableSource | null,
): TableField[] {
  const named = fieldsOfHeader(header, source, cellsOf);
  const fields = columns.map((cells, index) => {
    const byName = named[index];
    if (byName) return byName;
    // A column named otherwise never takes a field from one named for it.
    const byContent = fieldByContent(cells);
    return byContent && !named.includes(byContent) ? byContent : null;
  });
  return withType(columns, fields).map((field) => field ?? "skip");
}

export function mapColumns(
  rows: readonly string[][],
  hasHeader: boolean,
  source?: TableSource | null,
): TableField[] {
  const first = firstFilledRow(rows);
  if (first < 0) return [];
  const data = rows
    .slice(hasHeader ? first + 1 : first)
    .filter((row) => !isEmptyRow(row));
  const sample = data.slice(0, SAMPLE_ROWS);
  const columns = Array.from({ length: columnCount(rows) }, (_, index) =>
    filledCells(sample, index),
  );
  const cellsOf = (index: number) => filledCells(data, index);
  return withoutRepeats(
    hasHeader
      ? mapByHeader(columns, rows[first], cellsOf, source)
      : mapByContent(columns),
  );
}

function looksLikeData(cell: string): boolean {
  const text = cell.trim();
  return cellKind(text) !== null || isAddress(text) || isPort(text);
}

/** Two known names make a header, and one does where nothing looks like data. */
function looksLikeHeader(row: readonly string[]): boolean {
  const known = fieldsOfHeader(row).filter((field) => field !== null).length;
  return known > 1 || (known === 1 && !row.some(looksLikeData));
}

/** Whether the first row names the columns, and what each column holds. */
export function detectColumns(rows: readonly string[][]): DetectedColumns {
  const first = firstFilledRow(rows);
  if (first < 0) return { hasHeader: false, mapping: [], source: null };
  const hasHeader = looksLikeHeader(rows[first]);
  return {
    hasHeader,
    mapping: mapColumns(rows, hasHeader),
    source: hasHeader ? recogniseSource(rows[first]) : null,
  };
}

/** Gives a column a field, taking it from the column that had it. */
export function assignColumn(
  mapping: readonly TableField[],
  column: number,
  field: TableField,
): TableField[] {
  return mapping.map((current, index) => {
    if (index === column) return field;
    return current === field && !REPEATABLE.has(field) ? "skip" : current;
  });
}
