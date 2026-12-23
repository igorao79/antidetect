import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { translateBackendError } from "@/lib/backend-errors";
import { type OpenTable, openTable } from "@/lib/profile-table/open-table";
import type { TableContent, TableInput } from "@/lib/profile-table/types";

const EXTENSIONS = ["csv", "tsv", "txt", "xlsx", "json"];

interface SourceState {
  text: string;
  /** What the table was opened from, when not the text; that is empty then. */
  openedFrom: string | null;
  table: OpenTable | null;
  error: string | null;
}

const EMPTY: SourceState = {
  text: "",
  openedFrom: null,
  table: null,
  error: null,
};

const nameOf = (path: string) => path.split(/[\\/]/).pop() ?? path;

/**
 * The table a person pastes or opens. It outlives the dialog's visits, so
 * closing the dialog loses neither the text nor the corrected columns.
 */
export function useTableSource(onOpened: () => void) {
  const { t } = useTranslation();
  const [state, setState] = useState<SourceState>(EMPTY);
  const [reading, setReading] = useState(false);
  const requestRef = useRef(0);

  const read = useCallback(
    async (source: TableInput, openedFrom: string | null) => {
      const request = ++requestRef.current;
      setReading(true);
      let table: OpenTable | null = null;
      let error: string | null = null;
      try {
        const content = await invoke<TableContent>("read_profile_table", {
          source,
        });
        table = openTable(content);
        const nothing =
          content.kind === "json"
            ? "profileTable.fromTable.source.unknownJson"
            : "profileTable.fromTable.source.empty";
        if (!table) error = t(nothing);
      } catch (cause) {
        error = translateBackendError(t, cause);
      }
      if (requestRef.current !== request) return;
      setReading(false);
      if (!table) {
        // What was pasted or open before stays.
        setState((current) => ({ ...current, error }));
        return;
      }
      setState((current) => ({
        text: openedFrom ? "" : current.text,
        openedFrom,
        table,
        error: null,
      }));
      onOpened();
    },
    [onOpened, t],
  );

  const setText = useCallback((text: string) => {
    requestRef.current += 1;
    setReading(false);
    setState({ ...EMPTY, text });
  }, []);

  const openPath = useCallback(
    (path: string) =>
      read(
        { path },
        t("profileTable.fromTable.source.opened", { name: nameOf(path) }),
      ),
    [read, t],
  );

  /** Opens a paste like a file, without showing its text. */
  const openPasted = useCallback(
    (text: string) => read({ text }, t("profileTable.fromTable.source.pasted")),
    [read, t],
  );

  const chooseFile = useCallback(async () => {
    try {
      const path = await open({
        multiple: false,
        title: t("profileTable.fromTable.source.openFile"),
        filters: [
          {
            name: t("profileTable.fromTable.source.fileType"),
            extensions: EXTENSIONS,
          },
        ],
      });
      if (typeof path === "string") await openPath(path);
    } catch (error) {
      console.error("Failed to choose a table file:", error);
      setState((current) => ({
        ...current,
        error: t("profileTable.fromTable.source.openFailed"),
      }));
    }
  }, [openPath, t]);

  /** On to the columns; a table already read keeps its corrected ones. */
  const proceed = useCallback(async () => {
    if (state.table) onOpened();
    else await read({ text: state.text }, null);
  }, [onOpened, read, state.table, state.text]);

  const setTable = useCallback((table: OpenTable) => {
    setState((current) => ({ ...current, table }));
  }, []);

  return {
    ...state,
    reading,
    canProceed: !reading && (state.table !== null || state.text.trim() !== ""),
    setText,
    setTable,
    openPath,
    openPasted,
    chooseFile,
    proceed,
  };
}

export type TableSourceState = ReturnType<typeof useTableSource>;
