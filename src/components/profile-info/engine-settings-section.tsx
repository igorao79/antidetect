import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuFingerprint } from "react-icons/lu";
import { FuryConfigForm } from "@/components/fury-config-form";
import {
  DraftSaveBar,
  SectionHeader,
  useSavedFlash,
} from "@/components/profile-info/draft-save-bar";
import { SharedCamoufoxConfigForm } from "@/components/shared-camoufox-config-form";
import { useUnsavedChanges } from "@/hooks/use-unsaved-changes";
import { translateBackendError } from "@/lib/backend-errors";
import type { BrowserProfile, CamoufoxConfig, FuryConfig } from "@/types";

type EngineConfig = CamoufoxConfig & FuryConfig;

const storedConfig = (profile: BrowserProfile): EngineConfig =>
  (profile.browser === "fury"
    ? profile.fury_config
    : profile.camoufox_config) ?? {};

/** The settings of a Camoufox or Fury profile in its details (fork). */
export function EngineSettingsSection({
  profile,
  isDisabled,
  crossOsUnlocked,
}: {
  profile: BrowserProfile;
  isDisabled: boolean;
  crossOsUnlocked: boolean;
}) {
  const { t } = useTranslation();
  const isFury = profile.browser === "fury";
  const title = isFury
    ? t("trafficSaver.browserSettings")
    : t("profileInfo.sections.fingerprint");
  const initial = JSON.stringify(storedConfig(profile));
  const [config, setConfig] = useState(() => storedConfig(profile));
  const [isSaving, setIsSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { saved, flash, clear } = useSavedFlash();
  const dirty = JSON.stringify(config) !== initial;

  const discard = () => {
    setConfig(storedConfig(profile));
    setError(null);
  };

  // Keyed on the stored value, not the object: a profile list refresh hands a
  // new object with the same config and must not wipe the draft.
  useEffect(() => {
    setConfig(JSON.parse(initial) as EngineConfig);
    setError(null);
  }, [initial]);

  const save = async (): Promise<boolean> => {
    setIsSaving(true);
    setError(null);
    try {
      await invoke(isFury ? "update_fury_config" : "update_camoufox_config", {
        profileId: profile.id,
        config,
      });
      flash();
      return true;
    } catch (e) {
      setError(translateBackendError(t, e));
      return false;
    } finally {
      setIsSaving(false);
    }
  };

  useUnsavedChanges(`profile-info:${profile.id}:fingerprint`, {
    dirty,
    save,
    discard,
    label: title,
  });

  const onConfigChange = (key: keyof EngineConfig, value: unknown) => {
    setConfig((previous) => ({ ...previous, [key]: value }));
    setError(null);
    clear();
  };

  return (
    <div className="flex flex-col gap-3" data-slot="engine-settings">
      <SectionHeader
        icon={<LuFingerprint className="size-4" />}
        title={title}
      />
      {isFury ? (
        <FuryConfigForm
          config={config}
          onConfigChange={onConfigChange}
          readOnly={isDisabled}
        />
      ) : (
        <SharedCamoufoxConfigForm
          config={config}
          onConfigChange={onConfigChange}
          forceAdvanced
          readOnly={isDisabled}
          browserType="camoufox"
          crossOsUnlocked={crossOsUnlocked}
          limitedMode={!crossOsUnlocked}
          profileVersion={profile.version}
          profileBrowser="camoufox"
        />
      )}
      <DraftSaveBar
        dirty={dirty}
        saving={isSaving}
        saved={saved}
        error={error}
        disabled={isDisabled}
        onSave={() => void save()}
        onDiscard={discard}
      />
    </div>
  );
}
