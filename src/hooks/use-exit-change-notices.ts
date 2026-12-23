import { listen } from "@tauri-apps/api/event";
import type { TFunction } from "i18next";
import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { countryName } from "@/lib/country-name";
import {
  type CountryChange,
  countryChange,
  EXIT_CHANGE_GROUP_WINDOW_MS,
  type ExitChangeNotice,
  exitChangeNotice,
  type LastExitEvent,
} from "@/lib/last-exit";
import { dismissToast, isToastShown, showToast } from "@/lib/toast-utils";
import type { BrowserProfile } from "@/types";

const NOTICE_ID = "exit-change";
const NOTICE_DURATION_MS = 15_000;

function noticeText(t: TFunction, language: string, notice: ExitChangeNotice) {
  const countries = ({ from, to }: CountryChange) => ({
    from: countryName(language, from),
    to: countryName(language, to),
  });
  if (notice.kind === "one") {
    const values = { name: notice.name, ...countries(notice) };
    return { title: t("lastExit.toastOne", values) };
  }
  const count = notice.ids.length;
  const listed = notice.names.join(", ");
  return {
    title: notice.change
      ? t("lastExit.toastSame", { count, ...countries(notice.change) })
      : t("lastExit.toastMany", { count }),
    description:
      notice.more > 0
        ? t("proxyOutage.namesMore", { names: listed, more: notice.more })
        : listed,
  };
}

/**
 * Says when a profile comes out in another country than last time. There is
 * one toast at a time: a profile that moves while it is on screen joins it,
 * and its action stops them all.
 */
export function useExitChangeNotices(
  profiles: readonly BrowserProfile[],
  runningProfiles: ReadonlySet<string>,
  stop: (profile: BrowserProfile, opts?: { batch?: number }) => Promise<void>,
) {
  const { t, i18n } = useTranslation();
  const latest = useRef({ t, i18n, profiles, runningProfiles, stop });
  latest.current = { t, i18n, profiles, runningProfiles, stop };

  useEffect(() => {
    let disposed = false;
    let changes = new Map<string, CountryChange>();
    let told = new Map<string, CountryChange>();
    let timer: ReturnType<typeof setTimeout> | null = null;

    const stopAll = (ids: readonly string[]) => {
      const current = latest.current;
      const targets = current.profiles.filter(
        ({ id }) => ids.includes(id) && current.runningProfiles.has(id),
      );
      for (const profile of targets) {
        // The stop handler reports its own failures.
        current.stop(profile, { batch: targets.length }).catch(() => {});
      }
    };

    const flush = () => {
      timer = null;
      const { t: translate, i18n: active, profiles: known } = latest.current;
      told = new Map([...(isToastShown(NOTICE_ID) ? told : []), ...changes]);
      changes = new Map();
      const notice = exitChangeNotice(told, known);
      if (!notice) return;
      showToast({
        type: "info",
        id: NOTICE_ID,
        ...noticeText(translate, active.language, notice),
        duration: NOTICE_DURATION_MS,
        action: {
          label:
            notice.kind === "one"
              ? translate("common.buttons.stop")
              : translate("lastExit.stopAll"),
          onClick: () => {
            dismissToast(NOTICE_ID);
            stopAll(notice.ids);
          },
        },
      });
    };

    const unlisten = listen<LastExitEvent>(
      "profile-last-exit-changed",
      ({ payload }) => {
        const change = payload.warn ? countryChange(payload.exits) : null;
        if (disposed || !change) return;
        changes = new Map(changes).set(payload.profile_id, change);
        timer ??= setTimeout(flush, EXIT_CHANGE_GROUP_WINDOW_MS);
      },
    );
    return () => {
      disposed = true;
      if (timer) clearTimeout(timer);
      void unlisten.then((off) => off());
    };
  }, []);
}
