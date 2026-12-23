import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  ENGINES,
  type ProfileEngine,
} from "@/components/create-profile-dialog";
import { useBrowserDownload } from "@/hooks/use-browser-download";
import type { BrowserReleaseTypes } from "@/types";

/** The engines this computer can make profiles on. */
export function useOfferedEngines(): ProfileEngine[] {
  const [offered, setOffered] = useState<ProfileEngine[]>(["camoufox"]);
  useEffect(() => {
    void invoke<string[]>("get_supported_browsers")
      .then((browsers) =>
        setOffered(
          ENGINES.filter(
            (engine) => engine === "camoufox" || browsers.includes(engine),
          ),
        ),
      )
      .catch((error: unknown) => {
        console.error("Failed to read the supported engines:", error);
      });
  }, []);
  return offered;
}

export type EngineState =
  | "ready"
  | "loading"
  | "missing"
  | "downloading"
  | "unavailable";

/** Whether an engine is on disk, and what to do about it when it is not. */
export function useEngineReady(engine: ProfileEngine, enabled: boolean) {
  const {
    isBrowserDownloading,
    downloadBrowser,
    loadDownloadedVersions,
    downloadedVersionsMap,
  } = useBrowserDownload();
  const [latest, setLatest] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const requestRef = useRef(0);
  const downloading = isBrowserDownloading(engine);

  const load = useCallback(async () => {
    const request = ++requestRef.current;
    setLoading(true);
    setLatest(null);
    let version: string | null = null;
    try {
      const downloaded = await loadDownloadedVersions(engine);
      if (downloaded.length === 0) {
        const releases = await invoke<BrowserReleaseTypes>(
          "get_browser_release_types",
          { browserStr: engine },
        );
        version = releases.stable ?? null;
      }
    } catch (error) {
      console.error(`Failed to load ${engine} versions:`, error);
    }
    if (requestRef.current !== request) return;
    setLatest(version);
    setLoading(false);
  }, [engine, loadDownloadedVersions]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a finished download changes what is on disk
  useEffect(() => {
    if (enabled) void load();
  }, [enabled, load, downloading]);

  const isOnDisk = (downloadedVersionsMap[engine] ?? []).length > 0;
  let state: EngineState = latest ? "missing" : "unavailable";
  if (loading) state = "loading";
  if (downloading) state = "downloading";
  else if (isOnDisk) state = "ready";

  const download = useCallback(async () => {
    if (!latest) return;
    try {
      await downloadBrowser(engine, latest);
    } catch (error) {
      // The download reports its own failure in a toast, with Retry.
      console.error(`Failed to download ${engine}:`, error);
    }
  }, [downloadBrowser, engine, latest]);

  return { state, latest, download, retry: load };
}
