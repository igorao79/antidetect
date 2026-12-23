import { csvField } from "../profiles-csv";
import { HEADER_ALIASES, normaliseHeader } from "./aliases";
import type { TableField } from "./types";

/** The columns of the example, in the order a person fills them in. */
export const EXAMPLE_FIELDS = [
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
] as const satisfies readonly TableField[];

type ExampleField = (typeof EXAMPLE_FIELDS)[number];

const EXAMPLE_ROWS: Partial<Record<ExampleField, string>>[] = [
  {
    proxy: "http://user:password@203.0.113.10:8080",
    cookies:
      '[{"domain":".example.com","path":"/","name":"session","value":"abc"}]',
    tags: "work, eu",
    startUrls: "https://example.com",
    language: "en-US",
  },
  { proxy: "socks5://user:password@203.0.113.11:1080", tags: "work" },
];

/** A column's own name when Owl reads it back, else its English one. */
function headerOf(
  field: ExampleField,
  label: (field: ExampleField) => string,
  englishLabel: (field: ExampleField) => string,
): string {
  const own = label(field);
  return HEADER_ALIASES[normaliseHeader(own)] === field
    ? own
    : englishLabel(field);
}

export interface ExampleTexts {
  label: (field: ExampleField) => string;
  englishLabel: (field: ExampleField) => string;
  profileName: (n: number) => string;
  /** Spreadsheets split a CSV at `;` where the comma is the decimal mark. */
  delimiter: "," | ";";
}

export function exampleCsv(texts: ExampleTexts): string {
  const header = EXAMPLE_FIELDS.map((field) =>
    headerOf(field, texts.label, texts.englishLabel),
  );
  const rows = EXAMPLE_ROWS.map((row, index) =>
    EXAMPLE_FIELDS.map((field) =>
      field === "name" ? texts.profileName(index + 1) : (row[field] ?? ""),
    ),
  );
  return [header, ...rows]
    .map((cells) => cells.map(csvField).join(texts.delimiter))
    .join("\r\n");
}

export function csvDelimiter(locale?: string): "," | ";" {
  return new Intl.NumberFormat(locale).format(1.5).includes(",") ? ";" : ",";
}
