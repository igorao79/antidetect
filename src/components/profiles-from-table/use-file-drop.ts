import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";

/**
 * Hands over the path of a file dropped on the window while `active`, and says
 * whether one is held over it. Tauri takes file drops before the page does, and
 * the backend opens only a path that was really dropped.
 */
export function useFileDrop(
  active: boolean,
  onDrop: (path: string) => void,
): boolean {
  const [dragging, setDragging] = useState(false);
  const onDropRef = useRef(onDrop);
  onDropRef.current = onDrop;

  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void getCurrentWebview()
      .onDragDropEvent(({ payload }) => {
        if (disposed || payload.type === "over") return;
        setDragging(payload.type === "enter");
        const path = payload.type === "drop" ? payload.paths[0] : undefined;
        if (path) onDropRef.current(path);
      })
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch((error: unknown) => {
        console.warn("File drop listener unavailable", error);
      });
    return () => {
      disposed = true;
      setDragging(false);
      unlisten?.();
    };
  }, [active]);

  return dragging;
}
