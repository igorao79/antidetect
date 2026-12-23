import { type ReactNode, useId } from "react";
import { useTranslation } from "react-i18next";
import { FaChrome, FaFirefox } from "react-icons/fa";
import {
  ENGINE_LABELS,
  FIELD_LABEL_CLASS,
  optionPill,
  type ProfileEngine,
} from "@/components/create-profile-dialog";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  type SharedSettings,
  settingsFromTemplate,
  withoutDeleted,
} from "@/lib/profile-table/settings";
import { cn } from "@/lib/utils";
import type { GroupWithCount, ProfileTemplate, StoredProxy } from "@/types";
import { ProblemLine } from "./issue-text";
import { ProxyPoolPicker } from "./proxy-pool-picker";

const NONE = "__none__";

type Update = (update: (settings: SharedSettings) => SharedSettings) => void;

function Field({
  id,
  label,
  children,
  className,
}: {
  id: string;
  label: string;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("min-w-32 flex-1 space-y-1", className)}>
      <span id={id} className={cn(FIELD_LABEL_CLASS, "block truncate")}>
        {label}
      </span>
      {children}
    </div>
  );
}

function ChoiceField({
  slot,
  label,
  none,
  value,
  choices,
  onChange,
}: {
  slot: string;
  label: string;
  none: string;
  value: string | null;
  choices: { id: string; name: string }[];
  onChange: (id: string | null) => void;
}) {
  const id = useId();
  const isKnown = choices.some((choice) => choice.id === value);
  return (
    <Field id={id} label={label}>
      <Select
        value={isKnown && value ? value : NONE}
        onValueChange={(next) => onChange(next === NONE ? null : next)}
      >
        <SelectTrigger
          variant="soft"
          size="sm"
          data-slot={slot}
          aria-labelledby={id}
          className="w-full min-w-0 text-xs"
        >
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={NONE} className="text-xs">
            {none}
          </SelectItem>
          {choices.map((choice) => (
            <SelectItem key={choice.id} value={choice.id} className="text-xs">
              {choice.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );
}

function EngineField({
  engine,
  offered,
  onChange,
}: {
  engine: ProfileEngine;
  offered: ProfileEngine[];
  onChange: (engine: ProfileEngine) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  return (
    <Field
      id={id}
      label={t("createProfile.engine.label")}
      className="flex-none"
    >
      <div role="radiogroup" aria-labelledby={id} className="flex gap-1.5">
        {offered.map((option) => (
          <button
            key={option}
            type="button"
            role="radio"
            aria-checked={engine === option}
            className={cn(optionPill(engine === option), "text-xs")}
            onClick={() => onChange(option)}
          >
            {option === "camoufox" ? (
              <FaFirefox aria-hidden="true" />
            ) : (
              <FaChrome aria-hidden="true" />
            )}
            {ENGINE_LABELS[option]}
          </button>
        ))}
      </div>
    </Field>
  );
}

/** What every profile of the table gets where its row says nothing. */
export function SharedSettingsForm({
  settings,
  offered,
  templates,
  groups,
  storedProxies,
  onChange,
}: {
  settings: SharedSettings;
  offered: ProfileEngine[];
  templates: ProfileTemplate[];
  groups: GroupWithCount[];
  storedProxies: StoredProxy[];
  onChange: Update;
}) {
  const { t } = useTranslation();
  const titleId = useId();
  const tagsId = useId();
  const poolId = useId();

  return (
    <section
      aria-labelledby={titleId}
      data-slot="table-settings"
      className="shrink-0 space-y-2 rounded-lg bg-foreground/[0.03] p-3"
    >
      <p className="text-xs text-muted-foreground">
        <span id={titleId} className="font-medium text-foreground">
          {t("profileTable.fromTable.check.settings")}
        </span>{" "}
        {t("profileTable.fromTable.check.settingsHint")}
      </p>
      {settings.removedTemplate !== null && (
        <p role="alert" data-slot="table-template-removed" className="text-xs">
          <ProblemLine severity="warning">
            {t("profileTable.fromTable.check.templateRemoved", {
              name: settings.removedTemplate,
            })}
          </ProblemLine>
        </p>
      )}
      <div className="flex flex-wrap items-end gap-x-3 gap-y-2">
        {templates.length > 0 && (
          <ChoiceField
            slot="table-template"
            label={t("templates.label")}
            none={t("templates.none")}
            value={settings.template?.id ?? null}
            choices={templates}
            onChange={(id) => {
              const template = templates.find((item) => item.id === id);
              onChange((current) =>
                withoutDeleted(
                  settingsFromTemplate(current, template ?? null, offered),
                  storedProxies,
                  groups,
                ),
              );
            }}
          />
        )}
        {offered.length > 1 && (
          <EngineField
            engine={settings.engine}
            offered={offered}
            onChange={(engine) =>
              onChange((current) => ({ ...current, engine }))
            }
          />
        )}
        <ChoiceField
          slot="table-group"
          label={t("profileTable.fromTable.fields.group")}
          none={t("groups.noGroup")}
          value={settings.groupId}
          choices={groups}
          onChange={(groupId) =>
            onChange((current) => ({ ...current, groupId }))
          }
        />
        <Field id={tagsId} label={t("profileTable.fromTable.fields.tags")}>
          <Input
            variant="soft"
            data-slot="table-tags"
            aria-labelledby={tagsId}
            value={settings.tags}
            placeholder={t("profileTable.addTagsPlaceholder")}
            className="h-8 text-xs md:text-xs"
            onChange={(event) => {
              const tags = event.target.value;
              onChange((current) => ({ ...current, tags }));
            }}
          />
        </Field>
        <Field
          id={poolId}
          label={t("profileTable.fromTable.check.pool")}
          className="min-w-44"
        >
          <ProxyPoolPicker
            labelId={poolId}
            storedProxies={storedProxies}
            value={settings.proxyIds}
            engine={settings.engine}
            emptyLabel={
              settings.template?.settings.vpn_id
                ? t("profileTable.fromTable.check.poolVpn")
                : t("profileTable.fromTable.check.poolNone")
            }
            onChange={(update) =>
              onChange((current) => ({
                ...current,
                proxyIds: update(current.proxyIds),
              }))
            }
          />
        </Field>
      </div>
    </section>
  );
}
