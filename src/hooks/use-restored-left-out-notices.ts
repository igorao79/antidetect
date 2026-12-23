import { listen } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

const LEFT_OUT_EVENT = "restored-left-out";
const NOTICE_MS = 15_000;

/**
 * Says so when something brought back from the trash does not go back to the
 * Owl server it was on (fork): it, or something it uses, belongs to another
 * server or was never shared.
 */
export function useRestoredLeftOutNotices() {
  const { t } = useTranslation();
  useEffect(() => {
    const unlisten = listen<{ server: string }>(
      LEFT_OUT_EVENT,
      ({ payload: { server } }) => {
        toast.warning(t("trash.leftOut", { server }), {
          id: `${LEFT_OUT_EVENT}:${server}`,
          duration: NOTICE_MS,
        });
      },
    );
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, [t]);
}
