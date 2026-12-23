import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { type DragEvent, useEffect, useRef, useState } from "react";

/** A file a person chose or dropped, not read yet. */
export interface PickedFile {
  name: string;
  /** `null` for a native drop, which only tells the path. */
  bytes: number | null;
  read: () => Promise<string>;
}

export function pickedFromList(files: Iterable<File>): PickedFile[] {
  return Array.from(files, (file) => ({
    name: file.name,
    bytes: file.size,
    read: () => file.text(),
  }));
}

/** The backend reads only a path that was really dropped on the window. */
function pickedFromPaths(paths: readonly string[]): PickedFile[] {
  return paths.map((path) => ({
    name: path.split(/[\\/]/).pop() ?? path,
    bytes: null,
    read: () => invoke<string>("read_dropped_text_file", { path }),
  }));
}

const hasFiles = (event: DragEvent) =>
  Array.from(event.dataTransfer.types).includes("Files");

/**
 * Takes files dropped on the window or on the element that spreads
 * `dropHandlers`. macOS hands drops to Tauri before the webview sees them, so
 * the native event is listened to beside the HTML5 ones.
 */
export function useFileDrop(
  onFiles: (files: PickedFile[]) => void,
  disabled: boolean,
) {
  const [isDragging, setIsDragging] = useState(false);
  const depth = useRef(0);
  const latest = useRef({ onFiles, disabled });
  latest.current = { onFiles, disabled };

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent(({ payload }) => {
        if (disposed || latest.current.disabled) return;
        if (payload.type === "enter") setIsDragging(true);
        if (payload.type === "leave") setIsDragging(false);
        if (payload.type !== "drop") return;
        setIsDragging(false);
        if (payload.paths.length > 0) {
          latest.current.onFiles(pickedFromPaths(payload.paths));
        }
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
      unlisten?.();
    };
  }, []);

  const dropHandlers = {
    onDragEnter: (event: DragEvent) => {
      if (disabled || !hasFiles(event)) return;
      event.preventDefault();
      depth.current += 1;
      setIsDragging(true);
    },
    onDragOver: (event: DragEvent) => {
      if (!hasFiles(event)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = disabled ? "none" : "copy";
    },
    onDragLeave: () => {
      depth.current = Math.max(0, depth.current - 1);
      if (depth.current === 0) setIsDragging(false);
    },
    onDrop: (event: DragEvent) => {
      if (!hasFiles(event)) return;
      event.preventDefault();
      depth.current = 0;
      setIsDragging(false);
      if (!disabled) onFiles(pickedFromList(event.dataTransfer.files));
    },
  };

  return { isDragging, dropHandlers };
}
