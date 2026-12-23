import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import test from "node:test";

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith(".") && !/\.[cm]?[jt]s$/.test(specifier)) {
      return nextResolve(`${specifier}.ts`, context);
    }
    return nextResolve(specifier, context);
  },
});

const { csvDelimiter, EXAMPLE_FIELDS, exampleCsv } = await import(
  "./example.ts"
);
const { detectColumns } = await import("./columns.ts");

const LOCALES = new URL("../../i18n/locales/", import.meta.url);
const labelsOf = (file) =>
  JSON.parse(readFileSync(new URL(file, LOCALES), "utf8")).profileTable
    .fromTable.fields;
const english = labelsOf("en.json");
const headerOf = (labels, delimiter = ",") =>
  exampleCsv({
    label: (field) => labels[field],
    englishLabel: (field) => english[field],
    profileName: (n) => `Profile ${n}`,
    delimiter,
  })
    .split("\r\n")[0]
    .split(delimiter);

test("the example of every language is read back as it was meant", () => {
  for (const file of readdirSync(LOCALES).filter((f) => f.endsWith(".json"))) {
    const header = headerOf(labelsOf(file));
    const { hasHeader, mapping } = detectColumns([header]);
    assert.equal(hasHeader, true, file);
    assert.deepEqual(mapping, [...EXAMPLE_FIELDS], file);
  }
});

test("the English and the Russian example keep their own column names", () => {
  for (const file of ["en.json", "ru.json"]) {
    const labels = labelsOf(file);
    assert.deepEqual(
      headerOf(labels),
      EXAMPLE_FIELDS.map((field) => labels[field]),
      file,
    );
    assert.equal(detectColumns([headerOf(labels)]).source, "owl", file);
  }
});

test("the delimiter is the one a spreadsheet of this place expects", () => {
  assert.equal(csvDelimiter("en-US"), ",");
  assert.equal(csvDelimiter("ru-RU"), ";");
  assert.equal(headerOf(english, ";").length, EXAMPLE_FIELDS.length);
});
