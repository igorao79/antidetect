import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useState } from "react";
import type {
  TableCreateResult,
  TableProgress,
  TableRequest,
} from "@/lib/profile-table/types";

/** Runs the creation; the dialog can be closed and opened while it goes on. */
export function useTableCreate() {
  const [progress, setProgress] = useState<TableProgress | null>(null);
  const [stopping, setStopping] = useState(false);

  const create = useCallback(async (request: TableRequest, total: number) => {
    setStopping(false);
    setProgress({ done: 0, total });
    const unlisten = await listen<TableProgress>(
      "profile-table-progress",
      ({ payload }) => setProgress(payload),
    );
    try {
      return await invoke<TableCreateResult>(
        "create_profiles_from_table",
        request,
      );
    } finally {
      unlisten();
      setProgress(null);
    }
  }, []);

  const stop = useCallback(async () => {
    setStopping(true);
    try {
      await invoke("cancel_create_profiles_from_table");
    } catch (error) {
      setStopping(false);
      throw error;
    }
  }, []);

  return { progress, stopping, create, stop };
}
