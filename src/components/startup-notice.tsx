"use client";

import { invoke } from "@tauri-apps/api/core";
import { writeText as writeClipboardText } from "@tauri-apps/plugin-clipboard-manager";
import { type ReactNode, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuTriangleAlert } from "react-icons/lu";
import { Button } from "@/components/ui/button";
import type { StartupReport } from "@/hooks/use-startup-report";
import { translateBackendError } from "@/lib/backend-errors";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import type { BrowserProfile } from "@/types";

interface StartupNoticeProps {
  report: StartupReport | null;
  onDismiss: () => void;
  onChanged: () => Promise<void>;
}

function NoticeRow({
  kind,
  text,
  children,
}: {
  kind: string;
  text: string;
  children?: ReactNode;
}) {
  return (
    <li
      data-testid="startup-notice-row"
      data-kind={kind}
      className="flex flex-wrap items-center gap-x-3 gap-y-1"
    >
      <p className="min-w-0 flex-1 text-xs wrap-anywhere text-muted-foreground">
        {text}
      </p>
      {children && <div className="flex shrink-0 gap-1">{children}</div>}
    </li>
  );
}

/** Says what went wrong while nobody was looking: a crash, a data file or a
 *  profile that could not be read. It stays until it is closed. */
export function StartupNotice({
  report,
  onDismiss,
  onChanged,
}: StartupNoticeProps) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  if (!report) return null;
  const { crashed_run, damaged_files, damaged_profiles } = report;
  if (!crashed_run && !damaged_files.length && !damaged_profiles.length) {
    return null;
  }

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    try {
      await action();
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setBusy(false);
    }
  };
  const action = (label: string, work: () => Promise<void>) => (
    <Button
      type="button"
      size="sm"
      variant="soft"
      className="h-7"
      disabled={busy}
      onClick={() => void run(work)}
    >
      {label}
    </Button>
  );

  return (
    <section
      aria-label={t("startupNotice.title")}
      data-testid="startup-notice"
      className="mx-3 mt-3 flex items-start gap-3 rounded-xl bg-warning/10 p-3"
    >
      <LuTriangleAlert
        aria-hidden="true"
        className="mt-0.5 size-4 shrink-0 text-warning"
      />
      <ul className="max-h-40 min-w-0 flex-1 space-y-2 overflow-y-auto">
        {crashed_run && (
          <NoticeRow kind="crash" text={t("startupNotice.crashed")}>
            {action(t("settings.advanced.copyLogs"), async () => {
              await writeClipboardText(await invoke<string>("read_log_files"));
              showSuccessToast(t("settings.advanced.copyLogsSuccess"));
            })}
          </NoticeRow>
        )}
        {damaged_files.map((file) => (
          <NoticeRow
            key={file.kept_as}
            kind="file"
            text={t("startupNotice.damagedFile", {
              name: file.name,
              path: file.kept_as,
            })}
          />
        ))}
        {damaged_profiles.map(({ id, name, repairable }) => (
          <NoticeRow
            key={id}
            kind="profile"
            text={t("startupNotice.damagedProfile", {
              name: name ?? id.slice(0, 8),
            })}
          >
            {action(t("startupNotice.showFolder"), () =>
              invoke("show_damaged_profile_folder", { profileId: id }),
            )}
            {repairable &&
              action(t("startupNotice.repair"), async () => {
                const profile = await invoke<BrowserProfile>(
                  "repair_damaged_profile",
                  { profileId: id },
                );
                showSuccessToast(
                  t("startupNotice.repaired", { name: profile.name }),
                );
                await onChanged();
              })}
          </NoticeRow>
        ))}
      </ul>
      <Button
        type="button"
        size="sm"
        variant="subtle"
        className="h-7"
        onClick={onDismiss}
      >
        {t("common.buttons.close")}
      </Button>
    </section>
  );
}
