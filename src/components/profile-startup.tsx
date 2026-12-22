import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { translateBackendError } from "@/lib/backend-errors";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import type { BrowserProfile } from "@/types";

export type StartupMode = NonNullable<BrowserProfile["startup_mode"]>;
export function StartupButtons({
  mode,
  setMode,
  ephemeral,
}: {
  mode: StartupMode;
  setMode: (mode: StartupMode) => void;
  ephemeral?: boolean;
}) {
  const { t } = useTranslation();
  return (
    <div className="flex flex-wrap gap-2">
      {(["session", "blank", "pages"] as const).map((m) => (
        <Button
          type="button"
          key={m}
          size="sm"
          variant={m === mode ? "default" : "soft"}
          disabled={m === "session" && ephemeral}
          data-mode={m}
          aria-pressed={m === mode}
          onClick={() => setMode(m)}
        >
          {t(`localTools.${m}`)}
        </Button>
      ))}
    </div>
  );
}

export function ProfileStartup({
  profile,
  disabled,
}: {
  profile: BrowserProfile;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const [mode, setMode] = useState(
    // Without a stored choice the launch reopens the session, also when start
    // pages are left from before the choice existed (`startup.rs`).
    profile.startup_mode ??
      (!profile.ephemeral
        ? "session"
        : profile.start_urls?.length
          ? "pages"
          : "blank"),
  );
  const [text, setText] = useState((profile.start_urls ?? []).join("\n"));
  const [busy, setBusy] = useState(false);
  const save = async () => {
    setBusy(true);
    try {
      const result = await invoke<BrowserProfile>("update_profile_start_urls", {
        profileId: profile.id,
        mode,
        startUrls:
          mode === "pages" ? text.split("\n") : (profile.start_urls ?? []),
      });
      setText((result.start_urls ?? []).join("\n"));
      showSuccessToast(t("common.buttons.saved"));
    } catch (e) {
      showErrorToast(translateBackendError(t, e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <fieldset
      className="space-y-3"
      disabled={disabled || busy}
      data-slot="profile-startup"
    >
      <legend className="text-sm font-medium">
        {t("profileInfo.sections.startPages")}
      </legend>
      <StartupButtons
        mode={mode}
        setMode={setMode}
        ephemeral={profile.ephemeral}
      />
      {mode === "pages" && (
        <>
          <p className="text-xs text-muted-foreground">
            {t("startPages.description")}
          </p>
          <Textarea
            data-slot="profile-start-pages-input"
            id="start-pages"
            rows={4}
            aria-label={t("profileInfo.sections.startPages")}
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder={t("startPages.placeholder")}
          />
        </>
      )}
      <Button
        size="sm"
        variant="soft"
        disabled={mode === "pages" && !text.trim()}
        onClick={() => void save()}
      >
        {t("common.buttons.save")}
      </Button>
    </fieldset>
  );
}
