import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { translateBackendError } from "@/lib/backend-errors";
import { formatBytes } from "@/lib/format-bytes";
import {
  autoKey,
  measureLimit,
  monthOf,
  readLimit,
  writeLimit,
} from "@/lib/profile-limits";
import { notifySystem } from "@/lib/system-notify";
import { showErrorToast, showToast } from "@/lib/toast-utils";
import type { BrowserProfile, TrafficSnapshot } from "@/types";

/** Which profiles are copied by themselves lived in this window's storage
 *  before the backend took it over. */
async function handOverAutomaticBackups() {
  const keys = Object.keys(localStorage).filter((key) =>
    key.startsWith(autoKey("")),
  );
  for (const key of keys) {
    if (localStorage.getItem(key) === "1") {
      await invoke("local_profile_storage", {
        action: "automaticOn",
        id: key.slice(autoKey("").length),
      });
    }
    localStorage.removeItem(key);
  }
}

export function useProfileMaintenance(profiles: BrowserProfile[]) {
  const { t } = useTranslation();
  const latest = useRef({ profiles, t });
  latest.current = { profiles, t };
  useEffect(() => {
    handOverAutomaticBackups().catch((error) => {
      // The marks stay, so the next start tries again.
      console.error("Automatic backups not handed over:", error);
    });
    const pending = [
      listen("local-backups-changed", () => {
        window.dispatchEvent(new Event("owl-backups-updated"));
      }),
      listen<{ profile_id: string; error: string }>(
        "local-backup-failed",
        ({ payload }) => {
          const { profiles, t } = latest.current;
          const name = profiles.find((p) => p.id === payload.profile_id)?.name;
          showErrorToast(t("localTools.failed", { name: name ?? "" }), {
            description: translateBackendError(t, payload.error),
          });
        },
      ),
    ];
    return () => {
      for (const unlisten of pending) void unlisten.then((off) => off());
    };
  }, []);
  useEffect(() => {
    let alive = true;
    let busy = false;
    const poll = async () => {
      if (busy || !latest.current.profiles.some((p) => readLimit(p.id))) return;
      busy = true;
      try {
        const snapshots = await invoke<TrafficSnapshot[]>(
          "get_all_traffic_snapshots",
        );
        if (!alive) return;
        const now = monthOf(new Date());
        for (const snap of snapshots) {
          const id = snap.profile_id;
          if (!id) continue;
          const limit = readLimit(id);
          if (!limit) continue;
          const profile = latest.current.profiles.find((p) => p.id === id);
          if (!profile) continue;
          const total = snap.total_bytes_received + snap.total_bytes_sent;
          const { used, notify, next } = measureLimit(limit, total, now);
          if (limit.last !== total || limit.month !== now || notify)
            writeLimit(id, next);
          if (notify) {
            const title = latest.current.t("localTools.alert");
            const body = `${profile.name} · ${formatBytes(used)}`;
            showToast({ type: "info", title, description: body });
            void notifySystem({ title, body });
          }
        }
      } catch (e) {
        console.warn("Traffic refresh failed", e);
      } finally {
        busy = false;
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 10000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, []);
}
