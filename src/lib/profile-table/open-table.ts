import { type SourceTable, tableFromKeyValueText } from "./aliases";
import {
  assignColumn,
  columnCount,
  detectColumns,
  filledWidth,
  firstFilledRow,
  mapColumns,
} from "./columns";
import { tableFromJson } from "./json";
import { tableRemarks as remarksOf, toTableRows } from "./rows";
import type {
  TableContent,
  TableField,
  TableIssue,
  TableRow,
  TableSheet,
  TableSource,
} from "./types";

/** A table that was read, with what each of its columns is taken for. */
export interface OpenTable {
  sheets: TableSheet[];
  /** The sheet the profiles come from. */
  sheet: number;
  hasHeader: boolean;
  /** The header was made for a converted export, not typed by a person. */
  headerIsAdded: boolean;
  /** The export stopped half way: these are not all the profiles there were. */
  isIncomplete: boolean;
  /** Fields of AdsPower's text that Owl does not know, by name. */
  leftOutKeys: string[];
  /** How many columns there are beyond the ones that are read. */
  leftOutColumns: number;
  mapping: TableField[];
  source: TableSource | null;
}

const leftOutColumns = (rows: readonly string[][]): number =>
  filledWidth(rows) - columnCount(rows);

function openSheet(sheets: TableSheet[], sheet: number): OpenTable {
  return {
    sheets,
    sheet,
    headerIsAdded: false,
    isIncomplete: false,
    leftOutKeys: [],
    leftOutColumns: leftOutColumns(sheets[sheet].rows),
    ...detectColumns(sheets[sheet].rows),
  };
}

function openConverted(table: SourceTable | null): OpenTable | null {
  if (!table || table.rows.length === 0) return null;
  const rows = [table.headers, ...table.rows];
  return {
    sheets: [{ name: null, rows }],
    sheet: 0,
    hasHeader: true,
    headerIsAdded: true,
    isIncomplete: table.isIncomplete ?? false,
    leftOutKeys: table.leftOutKeys ?? [],
    leftOutColumns: leftOutColumns(rows),
    mapping: mapColumns(rows, true, table.source),
    source: table.source,
  };
}

/** AdsPower's TXT export arrives as one column, a line in each row. */
function openKeyValueText(sheets: TableSheet[]): OpenTable | null {
  const [only, ...others] = sheets;
  if (!only || others.length > 0 || columnCount(only.rows) !== 1) return null;
  const text = only.rows.map((row) => row[0] ?? "").join("\n");
  return openConverted(tableFromKeyValueText(text));
}

/** What `read_profile_table` gave, ready to look over; null when it is empty. */
export function openTable(content: TableContent): OpenTable | null {
  if (content.kind === "json")
    return openConverted(tableFromJson(content.text));
  const { sheets } = content;
  const filled = sheets.findIndex(({ rows }) => firstFilledRow(rows) >= 0);
  if (filled < 0) return null;
  return openKeyValueText(sheets) ?? openSheet(sheets, filled);
}

export function withSheet(table: OpenTable, sheet: number): OpenTable {
  return openSheet(table.sheets, sheet);
}

export function withHeader(table: OpenTable, hasHeader: boolean): OpenTable {
  const { rows } = table.sheets[table.sheet];
  return {
    ...table,
    hasHeader,
    mapping: mapColumns(rows, hasHeader),
  };
}

export function withField(
  table: OpenTable,
  column: number,
  field: TableField,
): OpenTable {
  return { ...table, mapping: assignColumn(table.mapping, column, field) };
}

export function tableRows(
  table: OpenTable,
  loginNote: (login: string) => string,
  storedNames?: ReadonlySet<string>,
): TableRow[] {
  const { rows } = table.sheets[table.sheet];
  return toTableRows({ ...table, rows, loginNote, storedNames });
}

/** What the rows alone tell and the check cannot know, by row number. */
export function tableRemarks(
  table: OpenTable,
  storedNames?: ReadonlySet<string>,
): Map<number, TableIssue[]> {
  const { rows } = table.sheets[table.sheet];
  return remarksOf({ ...table, rows, storedNames });
}
