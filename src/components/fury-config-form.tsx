"use client";

import { ProfileLanguageField } from "@/components/profile-language-field";
import { TrafficSaverFields } from "@/components/traffic-saver-fields";
import type { FuryConfig } from "@/types";

interface FuryConfigFormProps {
  config: FuryConfig;
  onConfigChange: (key: keyof FuryConfig, value: unknown) => void;
  readOnly?: boolean;
}

/** What a person chooses for a Fury profile (fork); its device is drawn. */
export function FuryConfigForm({
  config,
  onConfigChange,
  readOnly,
}: FuryConfigFormProps) {
  return (
    <div className="space-y-6">
      <ProfileLanguageField
        value={config.language}
        onChange={(value) => onConfigChange("language", value)}
        disabled={readOnly}
      />
      <TrafficSaverFields
        engine="fury"
        value={config}
        onChange={onConfigChange}
        disabled={readOnly}
      />
    </div>
  );
}
