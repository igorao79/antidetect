import type {
  CamoufoxConfig,
  ProfileTemplate,
  TemplateSettings,
} from "@/types";
import { splitTags } from "./rows";

export type TableEngine = "camoufox" | "fury" | "wayfern";

/** What every profile of a table gets where its row says nothing. */
export interface SharedSettings {
  template: ProfileTemplate | null;
  /** The name of the chosen template when it was deleted meanwhile. */
  removedTemplate: string | null;
  engine: TableEngine;
  groupId: string | null;
  /** As typed: separated by commas. */
  tags: string;
  /** Proxies for the rows without one, given out in turn. */
  proxyIds: string[];
}

export function sharedSettings(groupId: string | null): SharedSettings {
  return {
    template: null,
    removedTemplate: null,
    engine: "camoufox",
    groupId,
    tags: "",
    proxyIds: [],
  };
}

function templateProxies({ proxy_id, proxy_ids }: TemplateSettings): string[] {
  if (proxy_ids?.length) return proxy_ids;
  return proxy_id ? [proxy_id] : [];
}

export function settingsFromTemplate(
  current: SharedSettings,
  template: ProfileTemplate | null,
  offered: readonly TableEngine[],
): SharedSettings {
  if (!template) return { ...current, template: null, removedTemplate: null };
  const { settings } = template;
  const engine = settings.browser ?? "wayfern";
  return {
    template,
    removedTemplate: null,
    engine: offered.includes(engine) ? engine : current.engine,
    groupId: settings.group_id ?? current.groupId,
    tags: (settings.tags ?? []).join(", "),
    proxyIds: templateProxies(settings),
  };
}

/**
 * The settings with the chosen template as it is now. An edited one is applied
 * anew, except where the person chose otherwise; a deleted one is let go.
 */
export function withCurrentTemplate(
  shared: SharedSettings,
  templates: readonly ProfileTemplate[],
  offered: readonly TableEngine[],
): SharedSettings {
  const { template } = shared;
  if (!template) return shared;
  const current = templates.find(({ id }) => id === template.id);
  if (current === template) return shared;
  if (!current) {
    return { ...shared, template: null, removedTemplate: template.name };
  }
  const before = settingsFromTemplate(shared, template, offered);
  const after = settingsFromTemplate(shared, current, offered);
  const isUntouched = (key: "engine" | "groupId" | "tags" | "proxyIds") =>
    String(shared[key]) === String(before[key]);
  return {
    ...after,
    engine: isUntouched("engine") ? after.engine : shared.engine,
    groupId: isUntouched("groupId") ? after.groupId : shared.groupId,
    tags: isUntouched("tags") ? after.tags : shared.tags,
    proxyIds: isUntouched("proxyIds") ? after.proxyIds : shared.proxyIds,
  };
}

/**
 * The settings without proxies and a group that are gone: a template may still
 * name them, and the backend refuses the whole table for one.
 */
export function withoutDeleted(
  shared: SharedSettings,
  proxies: readonly { id: string }[],
  groups: readonly { id: string }[],
): SharedSettings {
  const proxyIds = shared.proxyIds.filter((id) =>
    proxies.some((proxy) => proxy.id === id),
  );
  const isGroupGone =
    shared.groupId !== null &&
    !groups.some((group) => group.id === shared.groupId);
  if (proxyIds.length === shared.proxyIds.length && !isGroupGone) return shared;
  return {
    ...shared,
    proxyIds,
    groupId: isGroupGone ? null : shared.groupId,
  };
}

/** The settings as the commands take them, over the template's other choices. */
export function toTemplateSettings(
  shared: SharedSettings,
  camoufoxDefault: CamoufoxConfig,
): TemplateSettings {
  const base = shared.template?.settings;
  const { engine, proxyIds } = shared;
  const { fingerprint: _, ...camoufox } = {
    ...camoufoxDefault,
    ...base?.camoufox_config,
  };
  return {
    ...base,
    browser: engine,
    camoufox_config: engine === "camoufox" ? camoufox : null,
    wayfern_config:
      engine === "wayfern" ? (base?.wayfern_config ?? null) : null,
    group_id: shared.groupId,
    tags: splitTags(shared.tags),
    proxy_id: proxyIds[0] ?? null,
    proxy_ids: proxyIds.length > 1 ? proxyIds : [],
    vpn_id: proxyIds.length > 0 ? null : (base?.vpn_id ?? null),
  };
}
