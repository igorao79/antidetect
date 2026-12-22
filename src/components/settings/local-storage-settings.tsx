import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuHardDrive, LuTrash2 } from "react-icons/lu";
import { DeleteConfirmationDialog } from "@/components/delete-confirmation-dialog";
import {
  SettingBlock,
  SettingsCard,
} from "@/components/settings/settings-primitives";
import { AnimatedSwitch as Switch } from "@/components/ui/animated-switch";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { translateBackendError } from "@/lib/backend-errors";
import { formatBytes } from "@/lib/format-bytes";
import { monthOf, readLimit, writeLimit } from "@/lib/profile-limits";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import type { BrowserProfile, TrafficSnapshot } from "@/types";

interface Backup {
  id: string;
  source: string;
  name: string;
  created: number;
  bytes: number;
  protected: boolean;
  automatic: boolean;
}
interface Usage {
  id: string;
  name: string;
  bytes: number | null;
  cache: number;
  running: boolean;
  protected: boolean;
}
interface Report {
  profiles: Usage[];
  backups: Backup[];
  unreadable: { id: string; bytes: number }[];
  automatic: string[];
  restored?: string;
}
type Action =
  | "list"
  | "scan"
  | "restore"
  | "delete"
  | "create"
  | "clearCache"
  | "automaticOn"
  | "automaticOff";
type Pending = {
  action: "restore" | "delete" | "clearCache";
  id: string;
  name: string;
  /** The profile the copy was made from is still here. */
  twin?: boolean;
};

function ProfileOptions({
  profile,
  busy,
  automatic,
  create,
  setAutomatic,
}: {
  profile: BrowserProfile;
  busy: boolean;
  automatic: boolean;
  create: () => void;
  setAutomatic: (on: boolean) => void;
}) {
  const { t } = useTranslation();
  const id = profile.id;
  const [limit, setLimit] = useState(() => readLimit(id));
  const [mb, setMb] = useState(() => limit?.mb.toString() ?? "");
  const [saving, setSaving] = useState(false);
  useEffect(() => {
    const sync = () => setLimit(readLimit(id));
    window.addEventListener("owl-limits-updated", sync);
    return () => window.removeEventListener("owl-limits-updated", sync);
  }, [id]);
  const save = async () => {
    setSaving(true);
    try {
      const amount = Number(mb);
      if (amount > 0) {
        const snapshot = await invoke<TrafficSnapshot | null>(
          "get_profile_traffic_snapshot",
          { profileId: id },
        );
        const total = snapshot
          ? snapshot.total_bytes_received + snapshot.total_bytes_sent
          : 0;
        const month = monthOf(new Date());
        const baseline =
          limit?.month === month && limit.last <= total
            ? limit.baseline
            : total;
        writeLimit(id, {
          mb: amount,
          month,
          baseline,
          last: total,
          notified: false,
        });
      } else writeLimit(id, null);
      showSuccessToast(t("common.buttons.saved"));
    } catch (e) {
      showErrorToast(translateBackendError(t, e));
    } finally {
      setSaving(false);
    }
  };
  const used =
    limit && limit.month === monthOf(new Date())
      ? Math.max(0, limit.last - limit.baseline)
      : 0;
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <label
          htmlFor="owl-backup-auto"
          className="flex items-center gap-2 text-xs"
        >
          <Switch
            id="owl-backup-auto"
            checked={automatic}
            disabled={busy}
            onCheckedChange={setAutomatic}
          />
          {t("localTools.auto")}
        </label>
        <Button
          size="sm"
          disabled={busy || !!profile.process_id}
          data-slot="local-backup-create"
          onClick={create}
        >
          {profile.process_id
            ? t("common.status.running")
            : t("localTools.create")}
        </Button>
      </div>
      <div className="space-y-2 pt-2">
        <label htmlFor="owl-mb" className="text-sm font-medium">
          {t("localTools.limit")}
        </label>
        <div className="flex items-center gap-2">
          <Input
            className="w-32"
            id="owl-mb"
            type="number"
            min={0}
            step="any"
            placeholder="0"
            value={mb}
            onChange={(e) => setMb(e.target.value)}
          />
          <Button
            size="sm"
            variant="soft"
            disabled={saving || !Number.isFinite(Number(mb)) || Number(mb) < 0}
            onClick={() => void save()}
          >
            {t("common.buttons.save")}
          </Button>
          {limit && (
            <span className="text-xs tabular-nums">
              {formatBytes(used)} / {formatBytes(limit.mb * 1024 * 1024)}
            </span>
          )}
        </div>
        <p className="text-xs text-muted-foreground">
          {t("localTools.limitHint")}
        </p>
      </div>
    </>
  );
}

export function LocalStorageSettings() {
  const { t } = useTranslation();
  const [profiles, setProfiles] = useState<BrowserProfile[]>([]);
  const [selected, setSelected] = useState("");
  const [copies, setCopies] = useState<Backup[]>([]);
  const [unreadable, setUnreadable] = useState<Report["unreadable"]>([]);
  const [automatic, setAutomatic] = useState<string[]>([]);
  const [usage, setUsage] = useState<Usage[] | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const [query, setQuery] = useState("");
  const selectedProfile =
    profiles.find((p) => p.id === selected) ?? profiles[0];
  const refresh = useCallback(
    async (action: Action = "list", id?: string) => {
      setBusy(true);
      try {
        const report = await invoke<Report>("local_profile_storage", {
          action,
          id,
        });
        setCopies(report.backups);
        setUnreadable(report.unreadable);
        setAutomatic(report.automatic);
        if (action === "scan") setUsage(report.profiles);
        if (action === "restore") setUsage(null);
        if (action === "clearCache")
          setUsage(
            (await invoke<Report>("local_profile_storage", { action: "scan" }))
              .profiles,
          );
        if (report.restored)
          showSuccessToast(`${t("trash.restore")} · ${report.restored}`);
        else if (action === "create")
          showSuccessToast(t("common.buttons.saved"));
        const list = await invoke<BrowserProfile[]>("list_browser_profiles");
        setProfiles(
          list
            .filter((p) => !p.temporary && !p.ephemeral)
            .sort((a, b) => a.name.localeCompare(b.name)),
        );
      } catch (e) {
        showErrorToast(translateBackendError(t, e));
      } finally {
        setBusy(false);
        setPending(null);
      }
    },
    [t],
  );
  useEffect(() => {
    const load = () => void refresh();
    load();
    window.addEventListener("owl-backups-updated", load);
    return () => window.removeEventListener("owl-backups-updated", load);
  }, [refresh]);
  const total = usage?.reduce((n, row) => n + (row.bytes ?? 0), 0) ?? 0;
  const backupTotal = [...copies, ...unreadable].reduce(
    (n, row) => n + row.bytes,
    0,
  );
  const sourceOf = (copy: Backup) => profiles.find((p) => p.id === copy.source);
  const matches = (name: string) =>
    name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase());
  return (
    <SettingsCard>
      <SettingBlock
        label={`${t("localTools.backups")} · ${formatBytes(backupTotal)}`}
        description={t("localTools.hint")}
      >
        {selectedProfile && (
          <div className="space-y-3">
            <Select value={selectedProfile.id} onValueChange={setSelected}>
              <SelectTrigger
                className="w-full"
                aria-label={t("localTools.select")}
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {profiles.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name} · {p.id.slice(0, 6)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <ProfileOptions
              key={selectedProfile.id}
              profile={selectedProfile}
              busy={busy}
              automatic={automatic.includes(selectedProfile.id)}
              create={() => void refresh("create", selectedProfile.id)}
              setAutomatic={(on) =>
                void refresh(
                  on ? "automaticOn" : "automaticOff",
                  selectedProfile.id,
                )
              }
            />
          </div>
        )}
        {!selectedProfile && !busy && (
          <p className="text-xs text-muted-foreground">
            {t("localTools.empty")}
          </p>
        )}
      </SettingBlock>
      <div className="space-y-3 p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h4 className="text-sm font-medium">
            {t("localTools.disk")}
            {usage && ` · ${formatBytes(total)}`}
          </h4>
          <Button
            size="sm"
            variant="soft"
            data-slot="local-scan"
            disabled={busy}
            onClick={() => void refresh("scan")}
          >
            <LuHardDrive />
            {busy
              ? t("common.buttons.loading")
              : usage
                ? t("common.buttons.refresh")
                : t("localTools.scan")}
          </Button>
        </div>
        {(copies.length > 0 || usage) && (
          <Input
            value={query}
            aria-label={t("common.buttons.search")}
            placeholder={t("common.buttons.search")}
            onChange={(e) => setQuery(e.target.value)}
          />
        )}
        {copies.length > 0 && (
          <div className="max-h-60 divide-y divide-foreground/10 overflow-y-auto">
            <h5 className="pb-2 text-xs text-muted-foreground">
              {t("localTools.backups")} · {copies.length}
            </h5>
            {copies
              .filter((b) => matches(b.name))
              .map((b) => (
                <div
                  key={b.id}
                  className="flex items-center gap-2 py-2"
                  data-slot="local-copy"
                >
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium">{b.name}</div>
                    <div className="text-xs text-muted-foreground">
                      {new Date(b.created * 1000).toLocaleString()} ·{" "}
                      {formatBytes(b.bytes)}
                      {b.automatic && ` · ${t("localTools.daily")}`}
                    </div>
                    {!b.protected && sourceOf(b)?.password_protected && (
                      <div className="text-xs text-warning-text">
                        {t("localTools.notProtected")}
                      </div>
                    )}
                  </div>
                  <Button
                    size="sm"
                    variant="soft"
                    data-slot="local-restore"
                    disabled={busy}
                    onClick={() =>
                      setPending({
                        ...b,
                        action: "restore",
                        twin: !!sourceOf(b),
                      })
                    }
                  >
                    {t("trash.restore")}
                  </Button>
                  <Button
                    size="icon"
                    variant="subtle"
                    disabled={busy}
                    aria-label={t("common.buttons.delete")}
                    onClick={() => setPending({ ...b, action: "delete" })}
                  >
                    <LuTrash2 />
                  </Button>
                </div>
              ))}
          </div>
        )}
        {unreadable.map((copy) => (
          <div
            key={copy.id}
            className="flex items-center gap-2"
            data-slot="local-copy-unreadable"
          >
            <p className="min-w-0 flex-1 text-xs text-muted-foreground">
              {t("localTools.unreadable")} · {formatBytes(copy.bytes)}
            </p>
            <Button
              size="icon"
              variant="subtle"
              disabled={busy}
              aria-label={t("common.buttons.delete")}
              onClick={() =>
                setPending({
                  id: copy.id,
                  name: t("localTools.backups"),
                  action: "delete",
                })
              }
            >
              <LuTrash2 />
            </Button>
          </div>
        ))}
        {usage && (
          <div
            className="max-h-72 divide-y divide-foreground/10 overflow-y-auto"
            data-slot="disk-report"
          >
            <h5 className="pb-2 text-xs text-muted-foreground">
              {t("localTools.disk")} · {usage.length}
            </h5>
            {usage
              .filter((row) => matches(row.name))
              .map((row) => (
                <div key={row.id} className="flex items-center gap-3 py-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex justify-between gap-2 text-xs">
                      <span className="truncate">{row.name}</span>
                      <span className="shrink-0 tabular-nums">
                        {row.bytes === null ? "—" : formatBytes(row.bytes)}
                      </span>
                    </div>
                    <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-foreground/10">
                      <div
                        className="h-full rounded-full bg-primary"
                        style={{
                          width: `${((row.bytes ?? 0) / Math.max(total, 1)) * 100}%`,
                        }}
                      />
                    </div>
                  </div>
                  {row.running ? (
                    <span className="text-xs text-muted-foreground">
                      {t("common.status.running")}
                    </span>
                  ) : (
                    row.cache > 0 && (
                      <Button
                        size="sm"
                        variant="soft"
                        disabled={busy}
                        onClick={() =>
                          setPending({ ...row, action: "clearCache" })
                        }
                      >
                        {t("localTools.cache")} · {formatBytes(row.cache)}
                      </Button>
                    )
                  )}
                </div>
              ))}
          </div>
        )}
      </div>
      {pending && (
        <DeleteConfirmationDialog
          isOpen
          isLoading={busy}
          onClose={() => setPending(null)}
          title={pending.name}
          description={
            pending.action === "restore"
              ? `${t("localTools.restore")}${pending.twin ? ` ${t("localTools.twin")}` : ""}`
              : pending.action === "delete"
                ? t("localTools.delete")
                : `${t("localTools.cache")} · ${pending.name}?`
          }
          confirmButtonText={
            pending.action === "restore"
              ? t("trash.restore")
              : pending.action === "clearCache"
                ? t("localTools.cache")
                : t("common.buttons.delete")
          }
          confirmButtonVariant={
            pending.action === "restore" ? "default" : "destructive"
          }
          onConfirm={() => refresh(pending.action, pending.id)}
        />
      )}
    </SettingsCard>
  );
}
