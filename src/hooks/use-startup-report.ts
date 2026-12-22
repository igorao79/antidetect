import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";
import type { StoppedQuickProfile } from "@/hooks/use-quick-profile";

/** What `startup_report.rs` found: things nobody was looking at. */
export interface StartupReport {
  crashed_run: { version: string; started_at: number } | null;
  damaged_files: { name: string; kept_as: string }[];
  damaged_profiles: { id: string; name: string | null; repairable: boolean }[];
  quick_profiles: StoppedQuickProfile[];
}

const NO_QUICK_PROFILES: StoppedQuickProfile[] = [];

export function useStartupReport() {
  const [report, setReport] = useState<StartupReport | null>(null);
  // Only what the first answer names: later a quick profile without a browser
  // may be one that is just being launched.
  const [quickProfiles, setQuickProfiles] = useState(NO_QUICK_PROFILES);

  const reload = useCallback(async () => {
    try {
      const next = await invoke<StartupReport>("get_startup_report");
      setReport(next);
      setQuickProfiles((first) =>
        first === NO_QUICK_PROFILES ? next.quick_profiles : first,
      );
    } catch (error) {
      console.error("Startup report not loaded:", error);
    }
  }, []);

  useEffect(() => {
    void reload();
    const pending = listen("startup-report-changed", () => void reload());
    return () => {
      void pending.then((unlisten) => unlisten());
    };
  }, [reload]);

  const dismiss = useCallback(() => {
    setReport(null);
    void invoke("dismiss_startup_report").catch((error) => {
      console.error("Startup report not dismissed:", error);
    });
  }, []);

  return { report, quickProfiles, reload, dismiss };
}
