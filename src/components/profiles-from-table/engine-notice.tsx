import { useTranslation } from "react-i18next";
import { LuLoaderCircle } from "react-icons/lu";
import {
  ENGINE_LABELS,
  type ProfileEngine,
  STATUS_CLASS,
} from "@/components/create-profile-dialog";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import type { useEngineReady } from "./use-engine-ready";

/** Says why profiles cannot be made on the chosen engine yet. */
export function EngineNotice({
  engine,
  readiness,
}: {
  engine: ProfileEngine;
  readiness: ReturnType<typeof useEngineReady>;
}) {
  const { t } = useTranslation();
  const browser = ENGINE_LABELS[engine];
  const { state, latest } = readiness;
  if (state === "ready" || state === "loading") return null;
  if (state === "downloading") {
    return (
      <p role="status" className={STATUS_CLASS}>
        <LuLoaderCircle
          className="size-3.5 shrink-0 animate-spin"
          aria-hidden="true"
        />
        {t("createProfile.version.createWhenReady", { browser })}
      </p>
    );
  }
  const isMissing = state === "missing" && latest !== null;
  return (
    <div role="status" className={cn(STATUS_CLASS, "py-1.5 pr-1.5")}>
      <p className="flex-1">
        {isMissing
          ? t("createProfile.version.needsDownload", {
              browser,
              version: latest,
            })
          : t("createProfile.version.fetchError")}
      </p>
      <Button
        size="sm"
        variant={isMissing ? "default" : "soft"}
        className="h-7 text-xs"
        onClick={() =>
          void (isMissing ? readiness.download() : readiness.retry())
        }
      >
        {isMissing ? t("common.buttons.download") : t("common.buttons.retry")}
      </Button>
    </div>
  );
}
