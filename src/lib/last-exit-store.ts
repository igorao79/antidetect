import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSyncExternalStore } from "react";
import type { LastExitEvent, LastExits } from "@/lib/last-exit";

/**
 * The last exits of all profiles, shared by the table and a profile's
 * details: read once, then kept up by the backend's event.
 */
let exits: LastExits = {};
let started = false;
const listeners = new Set<() => void>();

function publish(next: LastExits) {
  exits = next;
  for (const listener of listeners) listener();
}

async function start() {
  await listen<LastExitEvent>("profile-last-exit-changed", ({ payload }) =>
    publish({ ...exits, [payload.profile_id]: payload.exits }),
  );
  const stored = await invoke<LastExits>("get_profile_last_exits");
  // What an event brought meanwhile is newer.
  publish({ ...stored, ...exits });
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  if (!started) {
    started = true;
    start().catch((error: unknown) => {
      console.error("Failed to read the profiles' last exits:", error);
    });
  }
  return () => {
    listeners.delete(listener);
  };
}

export function useLastExits(): LastExits {
  return useSyncExternalStore(subscribe, () => exits);
}

/** Takes the mark of a changed country off a profile. */
export function dismissExitChange(profileId: string) {
  invoke("dismiss_profile_exit_change", { profileId }).catch(
    (error: unknown) => {
      console.error("Failed to dismiss an exit change:", error);
    },
  );
}
