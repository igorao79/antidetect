import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { translateBackendError } from "@/lib/backend-errors";
import {
  dismissToast,
  isToastShown,
  showErrorToast,
  showSuccessToast,
  showToast,
} from "@/lib/toast-utils";
import {
  noticesAfterSharing,
  parseTold,
  shareCommand,
  TOLD_COMPANIONS_KEY,
  tellOnce,
  type WithheldCompanions,
  type WithheldRecord,
  withheldMessageKey,
} from "@/lib/withheld-companions";

const WITHHELD_EVENT = "companions-withheld";
const SERVER_EVENT = "workspace-changed";

const noticeId = (profileId: string) => `${WITHHELD_EVENT}:${profileId}`;

/** Whether this is news, and remembers that it was told. */
function isNews(sent: WithheldCompanions): boolean {
  const { told, isNew } = tellOnce(
    parseTold(window.localStorage.getItem(TOLD_COMPANIONS_KEY)),
    sent,
  );
  window.localStorage.setItem(TOLD_COMPANIONS_KEY, JSON.stringify(told));
  return isNew;
}

/**
 * Says so, once, when a profile given to the server in use has a proxy, VPN,
 * group or extensions of another Owl server (fork). Those stay off this one,
 * unless the person shares them here from the notice. Sharing one ends what
 * every other open notice says about it.
 */
export function useWithheldCompanionNotices() {
  const { t } = useTranslation();
  const noticesRef = useRef(new Map<string, WithheldCompanions>());
  useEffect(() => {
    const notices = noticesRef.current;
    const close = (id: string) => {
      notices.delete(id);
      // Dismissing one that is gone would take the next one with this id.
      if (isToastShown(id)) dismissToast(id);
    };
    const show = (id: string, sent: WithheldCompanions) => {
      if (sent.records.length === 0) {
        close(id);
        return;
      }
      notices.set(id, sent);
      showToast({
        id,
        type: "info",
        title: t(withheldMessageKey(sent.records), {
          profile: sent.profile_name,
        }),
        duration: Number.POSITIVE_INFINITY,
        onCancel: () => close(id),
        action: {
          label: t("workspace.withheld.share"),
          onClick: () => void share(sent.records),
        },
      });
    };
    const share = async (records: readonly WithheldRecord[]) => {
      try {
        for (const record of records) {
          await invoke(...shareCommand(record));
          for (const [id, left] of noticesAfterSharing(notices, record)) {
            // One the person has swiped away stays away.
            if (isToastShown(id)) show(id, left);
            else close(id);
          }
        }
        showSuccessToast(t("workspace.withheld.shared"));
      } catch (error) {
        showErrorToast(translateBackendError(t, error));
      }
    };
    const unlistenWithheld = listen<WithheldCompanions>(
      WITHHELD_EVENT,
      ({ payload: sent }) => {
        const id = noticeId(sent.profile_id);
        const isNew = isNews(sent);
        // One still open follows the profile: its button shares what is
        // listed now, not what the person has replaced since.
        if (isNew || isToastShown(id)) show(id, sent);
      },
    );
    // "Here" would be another server after a switch.
    const unlistenServer = listen(SERVER_EVENT, () => {
      for (const id of [...notices.keys()]) close(id);
    });
    return () => {
      void unlistenWithheld.then((stop) => stop());
      void unlistenServer.then((stop) => stop());
    };
  }, [t]);
}
