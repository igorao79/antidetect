"use client";

import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";

type TrafficSwitch = "save_traffic" | "block_images";

interface TrafficSaverFieldsProps {
  engine: "camoufox" | "fury";
  value: Partial<Record<TrafficSwitch, boolean | null>>;
  onChange: (key: TrafficSwitch, value: boolean) => void;
  disabled?: boolean;
}

/** What a profile's browser does without so that it downloads less (fork). */
export function TrafficSaverFields({
  engine,
  value,
  onChange,
  disabled,
}: TrafficSaverFieldsProps) {
  const { t } = useTranslation();
  const id = useId();
  const switches: { key: TrafficSwitch; label: string; hint: string }[] = [
    {
      key: "save_traffic",
      label: t("trafficSaver.save"),
      hint: t(
        engine === "fury"
          ? "trafficSaver.saveHintFury"
          : "trafficSaver.saveHint",
      ),
    },
    {
      key: "block_images",
      label: t("trafficSaver.noImages"),
      hint: t("trafficSaver.noImagesHint"),
    },
  ];

  return (
    <div className="space-y-3">
      <Label>{t("trafficSaver.title")}</Label>
      {switches.map(({ key, label, hint }) => (
        <div key={key} className="flex items-start gap-x-2">
          <Checkbox
            id={`${id}-${key}`}
            data-traffic-switch={key}
            className="mt-0.5"
            checked={value[key] ?? false}
            onCheckedChange={(checked) => onChange(key, checked === true)}
            aria-describedby={`${id}-${key}-hint`}
            disabled={disabled}
          />
          <div className="min-w-0 space-y-1">
            <Label htmlFor={`${id}-${key}`}>{label}</Label>
            <p
              id={`${id}-${key}-hint`}
              className="text-xs text-muted-foreground"
            >
              {hint}
            </p>
          </div>
        </div>
      ))}
    </div>
  );
}
