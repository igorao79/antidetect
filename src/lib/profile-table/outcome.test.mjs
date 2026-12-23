import assert from "node:assert/strict";
import test from "node:test";
import { hasProblem, rowsNotCreated, withRemarks } from "./outcome.ts";

const issue = (severity, code) => ({ severity, field: "proxy", code });
const preview = (row, ...issues) => ({
  row,
  name: `Shop ${row}`,
  proxy: null,
  cookies: null,
  group: null,
  issues,
});

test("every row that made no profile is listed with the best known reason", () => {
  const rows = [
    preview(2),
    preview(
      3,
      issue("error", "PROXY_UNREADABLE"),
      issue("warning", "NAME_EXISTS"),
    ),
    preview(4),
    preview(5),
  ];
  assert.deepEqual(
    rowsNotCreated(rows, {
      created: [{ row: 2, id: "a", name: "Shop 2", warnings: [] }],
      failed: [
        { row: 3, name: "Shop 3", error: "generic" },
        { row: 4, name: "Shop 4", error: "disk" },
      ],
      cancelled: true,
    }),
    [
      {
        row: 3,
        name: "Shop 3",
        issues: [issue("error", "PROXY_UNREADABLE")],
        error: null,
      },
      { row: 4, name: "Shop 4", issues: [], error: "disk" },
      { row: 5, name: "Shop 5", issues: [], error: null },
    ],
  );
});

test("nothing is listed when every row became a profile", () => {
  assert.deepEqual(
    rowsNotCreated([preview(1)], {
      created: [{ row: 1, id: "a", name: "Shop 1", warnings: [] }],
      failed: [],
      cancelled: false,
    }),
    [],
  );
});

test("a warning is a problem to look at, a clean row is not", () => {
  assert.equal(hasProblem(preview(1, issue("warning", "NAME_EXISTS"))), true);
  assert.equal(hasProblem(preview(1)), false);
});

test("the dialog's own remarks join the check's, except on an unreadable proxy", () => {
  const remark = issue("warning", "PROXY_LOGIN_CONFLICT");
  const unreadable = issue("error", "PROXY_UNREADABLE");
  const answer = {
    rows: [preview(1), preview(2, unreadable), preview(3)],
    creatable: 2,
    newProxies: 0,
    newGroups: 0,
  };
  const remarks = new Map([
    [1, [remark]],
    [2, [remark]],
  ]);
  assert.deepEqual(
    withRemarks(answer, remarks).rows.map(({ issues }) => issues),
    [[remark], [unreadable], []],
  );
  assert.equal(withRemarks(answer, new Map()), answer);
});

test("the dialog's own refusal takes the place of the general one", () => {
  const incomplete = issue("error", "PROXY_INCOMPLETE");
  const taken = { severity: "warning", field: "name", code: "NAME_EXISTS" };
  const answer = {
    rows: [preview(1, issue("error", "PROXY_UNREADABLE"), taken)],
    creatable: 0,
    newProxies: 0,
    newGroups: 0,
  };
  const [row] = withRemarks(answer, new Map([[1, [incomplete]]])).rows;
  assert.deepEqual(row.issues, [taken, incomplete]);
});
