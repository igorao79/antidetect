"use client";

import { useTranslation } from "react-i18next";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import type { CookieWriteMode } from "@/types";

interface CookieWriteModeChoiceProps {
  mode: CookieWriteMode;
  onModeChange: (mode: CookieWriteMode) => void;
  disabled: boolean;
  /** What each mode does, where that is not about a paste. */
  descriptions?: { merge: string; replace: string };
  /** What replacing would delete, when that is known. */
  replaceNote?: string | null;
  className?: string;
}

/** What an import does to the cookies a profile already has. */
export function CookieWriteModeChoice({
  mode,
  onModeChange,
  disabled,
  descriptions,
  replaceNote,
  className,
}: CookieWriteModeChoiceProps) {
  const { t } = useTranslation();
  const choices = [
    {
      id: "cookie-mode-merge",
      value: "merge",
      label: t("cookies.paste.modeMerge"),
      description: descriptions?.merge ?? t("cookies.paste.modeMergeDesc"),
      note: null,
    },
    {
      id: "cookie-mode-replace",
      value: "replaceMatchingSites",
      label: t("cookies.paste.modeReplace"),
      description: descriptions?.replace ?? t("cookies.paste.modeReplaceDesc"),
      note: replaceNote,
    },
  ];

  return (
    <div className="space-y-2">
      <Label>{t("common.labels.mode")}</Label>
      <RadioGroup
        value={mode}
        disabled={disabled}
        aria-label={t("common.labels.mode")}
        className={className}
        onValueChange={(value) => {
          onModeChange(value as CookieWriteMode);
        }}
      >
        {choices.map((choice) => (
          <label
            key={choice.id}
            htmlFor={choice.id}
            className="flex cursor-pointer items-start gap-2"
          >
            <RadioGroupItem
              id={choice.id}
              value={choice.value}
              className="mt-0.5"
            />
            <span className="space-y-0.5">
              <span className="block text-sm font-medium">{choice.label}</span>
              <span className="block text-xs text-muted-foreground">
                {choice.description}
              </span>
              {choice.note && (
                <span className="block text-xs text-warning-text">
                  {choice.note}
                </span>
              )}
            </span>
          </label>
        ))}
      </RadioGroup>
    </div>
  );
}
