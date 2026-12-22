import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

/** Whether this computer has the script the Cloudflare page runs. Without it
 *  the page has nothing to do and is not offered. */
export function useCloudflareAvailable(): boolean {
  const [available, setAvailable] = useState(false);
  useEffect(() => {
    let mounted = true;
    invoke<boolean>("cloudflare_available")
      .then((found) => {
        if (mounted) setAvailable(found);
      })
      .catch((error) => {
        console.error("Cloudflare script check failed:", error);
      });
    return () => {
      mounted = false;
    };
  }, []);
  return available;
}
