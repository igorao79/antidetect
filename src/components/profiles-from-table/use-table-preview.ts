import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { translateBackendError } from "@/lib/backend-errors";
import type {
  TablePreview,
  TableRequest,
  TableRow,
} from "@/lib/profile-table/types";
import type { TemplateSettings } from "@/types";

/** Long enough to type a tag without asking for every letter. */
const DEBOUNCE_MS = 250;

/**
 * The rows checked by the backend, asked again after every change. While an
 * answer is on its way the previous one stays, marked `checking`; an answer to
 * an older question is dropped.
 */
export function useTablePreview(
  rows: TableRow[],
  settings: TemplateSettings,
  enabled: boolean,
) {
  const { t } = useTranslation();
  const [preview, setPreview] = useState<TablePreview | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const requestRef = useRef(0);
  const askedRowsRef = useRef<TableRow[] | null>(null);

  useEffect(() => {
    if (!enabled) return;
    const request = ++requestRef.current;
    const isLatest = () => requestRef.current === request;
    // Other rows make the old answer meaningless; other settings only dated.
    const isNewTable = askedRowsRef.current !== rows;
    askedRowsRef.current = rows;
    if (isNewTable) setPreview(null);
    setChecking(true);
    const timer = window.setTimeout(
      async () => {
        const args: TableRequest = { rows, settings };
        try {
          const answer = await invoke<TablePreview>(
            "preview_profile_table",
            args,
          );
          if (!isLatest()) return;
          setPreview(answer);
          setError(null);
        } catch (cause) {
          if (!isLatest()) return;
          setPreview(null);
          setError(translateBackendError(t, cause));
        }
        setChecking(false);
      },
      isNewTable ? 0 : DEBOUNCE_MS,
    );
    return () => {
      window.clearTimeout(timer);
      requestRef.current += 1;
    };
  }, [enabled, rows, settings, t]);

  return { preview, checking, error };
}
