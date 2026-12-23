"use client";

import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { TeamActivityLog } from "@/components/team-activity-log";
import { SettingsPanel } from "@/components/ui/settings-panel";
import { parseBackendError } from "@/lib/backend-errors";
import type { ActivitySource } from "@/lib/team-activity";
import {
  exportWorkspaceActivityCsv,
  listWorkspaceActivity,
  listWorkspacePeople,
  WORKSPACE_ACTIVITY_TYPES,
  workspaceActivityCsv,
  workspaceActivityLine,
} from "@/lib/workspace-activity";

/** Calls `onBack` whenever the window or the page is in front again. */
function useWhenBack(active: boolean, onBack: () => void) {
  useEffect(() => {
    if (!active) return;
    const check = () => {
      if (document.visibilityState === "visible") onBack();
    };
    window.addEventListener("focus", check);
    document.addEventListener("visibilitychange", check);
    return () => {
      window.removeEventListener("focus", check);
      document.removeEventListener("visibilitychange", check);
    };
  }, [active, onBack]);
}

/**
 * The journal of the joined Owl server, on the Server page of its owner: who
 * opened, closed, shared, deleted or changed what (fork).
 */
export function WorkspaceActivity() {
  const { t, i18n } = useTranslation();
  const [outdated, setOutdated] = useState(false);

  const askAgain = useCallback(() => {
    listWorkspaceActivity(null, {}, 1).then(
      () => setOutdated(false),
      () => {
        // Still without a journal, or out of reach: the note stays.
      },
    );
  }, []);
  useWhenBack(outdated, askAgain);

  const source = useMemo<ActivitySource>(() => {
    const language = i18n.language;
    return {
      title: t("workspaceActivity.title"),
      description: t("workspaceActivity.description"),
      targetTypes: WORKSPACE_ACTIVITY_TYPES.map((value) => ({
        value,
        label:
          value === "api_key"
            ? t("integrations.server.keys")
            : t(`teamActivity.types.${value}`),
      })),
      fileName: "owl-activity",
      list: async (cursor, filter) => {
        try {
          return await listWorkspaceActivity(cursor, filter);
        } catch (error) {
          const code = parseBackendError(error)?.code;
          setOutdated(code === "WORKSPACE_SERVER_OUTDATED");
          throw error;
        }
      },
      people: listWorkspacePeople,
      exportCsv: (path, filter, localNames) =>
        exportWorkspaceActivityCsv(path, filter, (items) =>
          workspaceActivityCsv(items, t, localNames, language),
        ),
      line: (item, localNames) =>
        workspaceActivityLine(item, t, localNames, language),
    };
  }, [t, i18n.language]);

  return (
    <SettingsPanel data-testid="workspace-activity">
      {outdated ? (
        <div className="flex flex-col gap-0.5">
          <h3 className="text-sm font-medium">
            {t("workspaceActivity.title")}
          </h3>
          <p className="text-xs text-muted-foreground">
            {t("workspaceActivity.outdated")}
          </p>
        </div>
      ) : (
        <TeamActivityLog source={source} />
      )}
    </SettingsPanel>
  );
}
