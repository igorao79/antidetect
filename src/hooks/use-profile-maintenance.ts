import { invoke } from "@tauri-apps/api/core";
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

export function useProfileMaintenance(
  profiles: BrowserProfile[],
  running: Set<string>,
) {
  const { t } = useTranslation();
  const latest = useRef({ profiles, t });
  latest.current = { profiles, t };
  const previous = useRef(new Set<string>());
  useEffect(() => {
    const stopped = [...previous.current].filter(
      (id) => !running.has(id) && localStorage.getItem(autoKey(id)) === "1",
    );
    previous.current = new Set(running);
    for (const id of stopped) {
      // Give exit processing time to seal a protected profile.
      window.setTimeout(() => {
        if (
          !latest.current.profiles.some((p) => p.id === id) ||
          previous.current.has(id) ||
          localStorage.getItem(autoKey(id)) !== "1"
        )
          return;
        void invoke("local_profile_storage", { action: "automatic", id })
          .then(() => window.dispatchEvent(new Event("owl-backups-updated")))
          .catch((e) =>
            showErrorToast(translateBackendError(latest.current.t, e)),
          );
      }, 4000);
    }
  }, [running]);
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
