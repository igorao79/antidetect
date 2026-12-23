import { invoke } from "@tauri-apps/api/core";
import * as React from "react";
import { useTranslation } from "react-i18next";
import { DeleteConfirmationDialog } from "@/components/delete-confirmation-dialog";
import { Button } from "@/components/ui/button";
import { translateBackendError } from "@/lib/backend-errors";
import {
  changesTheirPassword,
  passwordChange,
  passwordsMatter,
  type RestorePoint,
} from "@/lib/restore-points";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import type { BrowserProfile } from "@/types";

function formatBytes(bytes: number, language: string): string {
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toLocaleString(language, { maximumFractionDigits: 1 })} ${units[unit]}`;
}

/** The copies the sync server keeps of a synced profile's data. */
export function RestorePoints({
  profile,
  isDisabled,
  mayDelete = true,
  request = null,
}: {
  profile: BrowserProfile;
  isDisabled: boolean;
  /** Whoever may delete versions may also change the password with one. */
  mayDelete?: boolean;
  /** Set when the person asked for this list; it scrolls into view. */
  request?: object | null;
}) {
  const profileId = profile.id;
  const { t, i18n } = useTranslation();
  const [points, setPoints] = React.useState<RestorePoint[] | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [restoring, setRestoring] = React.useState<RestorePoint | null>(null);
  const [deleting, setDeleting] = React.useState<RestorePoint | null>(null);
  const listRef = React.useRef<HTMLDivElement>(null);

  const load = React.useCallback(async () => {
    try {
      setPoints(
        await invoke<RestorePoint[]>("list_restore_points", { profileId }),
      );
      setError(null);
    } catch (err) {
      setError(translateBackendError(t, err));
    }
  }, [profileId, t]);

  React.useEffect(() => {
    void load();
  }, [load]);

  // The list has its height only once it is loaded.
  const loaded = points !== null || error !== null;
  React.useEffect(() => {
    if (request && loaded) listRef.current?.scrollIntoView({ block: "start" });
  }, [request, loaded]);

  const run = async (work: () => Promise<unknown>, done: string) => {
    setBusy(true);
    try {
      await work();
      showSuccessToast(done);
    } catch (err) {
      showErrorToast(translateBackendError(t, err));
    } finally {
      // A restore that failed may have saved a version first.
      await load();
      setBusy(false);
    }
  };

  const when = (iso: string) => {
    const date = new Date(iso);
    return Number.isNaN(date.getTime())
      ? iso
      : date.toLocaleString(i18n.language, {
          dateStyle: "medium",
          timeStyle: "short",
        });
  };

  const isProtected = profile.password_protected === true;
  const change = restoring ? passwordChange(isProtected, restoring) : null;
  const restoreDescription = [
    t("restorePoints.restoreDescription", {
      when: restoring ? when(restoring.createdAt) : "",
    }),
    change && t(`restorePoints.passwordChange.${change}`),
    restoring?.incomplete && t("restorePoints.incompleteNote"),
  ]
    .filter(Boolean)
    .join(" ");

  const showsPasswords = passwordsMatter(isProtected, points ?? []);
  const facts = (point: RestorePoint) =>
    [
      t(`restorePoints.kind.${point.kind}`),
      formatBytes(point.bytes, i18n.language),
      showsPasswords &&
        point.needsPassword !== undefined &&
        t(
          point.needsPassword
            ? "restorePoints.needsPassword"
            : "restorePoints.noPassword",
        ),
    ]
      .filter(Boolean)
      .join(" · ");

  return (
    <div
      ref={listRef}
      className="rounded-lg bg-foreground/5 px-3 py-2"
      data-slot="restore-points"
    >
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs font-medium text-muted-foreground">
          {t("restorePoints.title")}
        </p>
        <Button
          variant="soft"
          size="sm"
          className="h-7"
          disabled={isDisabled || busy || points === null}
          onClick={() =>
            void run(
              () => invoke("create_restore_point", { profileId }),
              t("restorePoints.created"),
            )
          }
          data-slot="restore-point-create"
        >
          {t("restorePoints.create")}
        </Button>
      </div>
      <p className="mt-0.5 text-xs text-muted-foreground">
        {t("restorePoints.hint")}
      </p>
      <p className="mt-1 text-xs text-muted-foreground">
        {t("restorePoints.contents")}
      </p>
      {error && <p className="mt-1 text-xs text-destructive-text">{error}</p>}
      {points && points.length === 0 && (
        <p className="mt-1 text-xs text-muted-foreground">
          {t("restorePoints.empty")}
        </p>
      )}
      {points && points.length > 0 && (
        <ul className="mt-1 flex flex-col">
          {points.map((point) => {
            const isNotTheirs =
              !mayDelete && changesTheirPassword(isProtected, point);
            return (
              <li
                key={point.id}
                className="row-reveal flex items-center justify-between gap-2 rounded-md px-1 py-1 text-sm hover:bg-foreground/5"
                data-point={point.id}
                data-kind={point.kind}
              >
                <span className="flex min-w-0 flex-col">
                  <span className="truncate">{when(point.createdAt)}</span>
                  <span className="text-xs text-muted-foreground">
                    {facts(point)}
                  </span>
                  {point.incomplete && (
                    <span className="text-xs text-warning-text">
                      {t("restorePoints.incomplete")}
                    </span>
                  )}
                  {isNotTheirs && (
                    <span className="text-xs text-muted-foreground">
                      {t("restorePoints.passwordNotYours")}
                    </span>
                  )}
                </span>
                <span className="flex shrink-0 gap-1">
                  <Button
                    variant="subtle"
                    size="sm"
                    className="h-7"
                    disabled={isDisabled || busy || isNotTheirs}
                    onClick={() => setRestoring(point)}
                    data-slot="restore-point-restore"
                  >
                    {t("restorePoints.restore")}
                  </Button>
                  {mayDelete && (
                    <Button
                      variant="subtle"
                      size="sm"
                      className="h-7"
                      disabled={isDisabled || busy}
                      onClick={() => setDeleting(point)}
                      data-slot="restore-point-delete"
                    >
                      {t("common.buttons.delete")}
                    </Button>
                  )}
                </span>
              </li>
            );
          })}
        </ul>
      )}
      <DeleteConfirmationDialog
        isOpen={restoring !== null}
        onClose={() => setRestoring(null)}
        onConfirm={async () => {
          const point = restoring;
          setRestoring(null);
          if (!point) return;
          await run(
            () => invoke("restore_restore_point", { profileId, id: point.id }),
            t("restorePoints.restored"),
          );
        }}
        title={t("restorePoints.restoreTitle")}
        description={restoreDescription}
        confirmButtonText={t("restorePoints.restore")}
        confirmButtonVariant="default"
        isLoading={busy}
      />
      <DeleteConfirmationDialog
        isOpen={deleting !== null}
        onClose={() => setDeleting(null)}
        onConfirm={async () => {
          const point = deleting;
          setDeleting(null);
          if (!point) return;
          await run(
            () => invoke("delete_restore_point", { profileId, id: point.id }),
            t("restorePoints.deleted"),
          );
        }}
        title={t("restorePoints.deleteTitle")}
        description={t("restorePoints.deleteDescription", {
          when: deleting ? when(deleting.createdAt) : "",
        })}
        confirmButtonText={t("common.buttons.delete")}
        isLoading={busy}
      />
    </div>
  );
}
