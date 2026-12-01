"use client";

import type { TFunction } from "i18next";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuMapPinned, LuUnplug } from "react-icons/lu";
import { Button } from "@/components/ui/button";
import { outageReason } from "@/hooks/use-proxy-outages";
import type { ElsewhereExit, ExitPlace, OutageRow } from "@/lib/proxy-outages";

type Props = {
  rows: readonly OutageRow[];
  onOpen: (profileId: string) => void;
  onStop: (profileId: string) => Promise<void>;
  onRestart: (profileId: string) => Promise<void>;
};

function countryName(language: string, country: string): string {
  try {
    return (
      new Intl.DisplayNames([language], { type: "region" }).of(country) ??
      country
    );
  } catch {
    return country;
  }
}

function placeName(language: string, place: ExitPlace): string {
  return place.country
    ? `${countryName(language, place.country)} (${place.timezone})`
    : place.timezone;
}

/** Where the session came back from, against where it was launched for. */
function elsewhereNote(
  t: TFunction,
  language: string,
  elsewhere: ElsewhereExit,
): string {
  const { from, to } = elsewhere;
  if (!to || !from) return t("proxyOutage.movedUnknown");
  const key =
    from.country === to.country
      ? "proxyOutage.movedZone"
      : "proxyOutage.movedCountry";
  return t(key, {
    from: placeName(language, from),
    to: placeName(language, to),
  });
}

function OutageItem({
  row,
  onOpen,
  onStop,
}: {
  row: OutageRow;
  onOpen: Props["onOpen"];
  onStop: Props["onStop"];
}) {
  const { t } = useTranslation();
  const nameId = useId();
  const [isStopping, setIsStopping] = useState(false);
  const note = !row.cut
    ? t("proxyOutage.waiting")
    : row.reconnecting
      ? t("proxyOutage.reconnecting")
      : t("proxyOutage.cut");

  const handleStop = async () => {
    setIsStopping(true);
    try {
      await onStop(row.profileId);
    } catch {
      // The stop handler already reported the failure.
    } finally {
      setIsStopping(false);
    }
  };

  return (
    <li
      data-testid="proxy-outage-row"
      data-profile-id={row.profileId}
      className="flex flex-wrap items-center gap-x-3 gap-y-1"
    >
      <p className="min-w-0 flex-1 text-xs">
        <span id={nameId} className="font-medium text-foreground">
          {row.name}
        </span>
        <span className="text-muted-foreground">
          {" · "}
          {outageReason(t, row.code)} {note}
        </span>
      </p>
      <div className="flex shrink-0 gap-1">
        <Button
          type="button"
          size="sm"
          variant="subtle"
          className="h-7"
          aria-describedby={nameId}
          onClick={() => onOpen(row.profileId)}
        >
          {t("profileTable.menu.openDetails")}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="soft"
          className="h-7 text-destructive-text"
          aria-describedby={nameId}
          disabled={isStopping}
          onClick={() => void handleStop()}
        >
          {t("common.buttons.stop")}
        </Button>
      </div>
    </li>
  );
}

function ElsewhereItem({
  row,
  elsewhere,
  onOpen,
  onRestart,
}: {
  row: OutageRow;
  elsewhere: ElsewhereExit;
  onOpen: Props["onOpen"];
  onRestart: Props["onRestart"];
}) {
  const { t, i18n } = useTranslation();
  const nameId = useId();
  const [isRestarting, setIsRestarting] = useState(false);

  const handleRestart = async () => {
    setIsRestarting(true);
    try {
      await onRestart(row.profileId);
    } catch {
      // The stop and launch handlers already reported the failure.
    } finally {
      setIsRestarting(false);
    }
  };

  return (
    <li
      data-testid="proxy-elsewhere-row"
      data-profile-id={row.profileId}
      className="flex flex-wrap items-center gap-x-3 gap-y-1"
    >
      <p className="min-w-0 flex-1 text-xs">
        <span id={nameId} className="font-medium text-foreground">
          {row.name}
        </span>
        <span className="text-muted-foreground">
          {" · "}
          {elsewhereNote(t, i18n.language, elsewhere)}
        </span>
      </p>
      <div className="flex shrink-0 gap-1">
        <Button
          type="button"
          size="sm"
          variant="subtle"
          className="h-7"
          aria-describedby={nameId}
          onClick={() => onOpen(row.profileId)}
        >
          {t("profileTable.menu.openDetails")}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="soft"
          className="h-7"
          aria-describedby={nameId}
          disabled={isRestarting}
          onClick={() => void handleRestart()}
        >
          {t("proxyOutage.restart")}
        </Button>
      </div>
    </li>
  );
}

/**
 * Running profiles whose proxy stopped answering, above the page content,
 * and those back online from another place than they were launched for.
 * Never modal: it takes its own height and leaves when the last profile
 * recovers, stops or is gone. The live region stays mounted, so a screen
 * reader hears the banner arrive.
 */
export function ProxyOutageBanner({ rows, onOpen, onStop, onRestart }: Props) {
  const { t } = useTranslation();
  const titleId = useId();
  const movedTitleId = useId();
  const outages = rows.filter((row) => !row.elsewhere);
  const moved = rows.filter((row) => row.elsewhere);
  return (
    <div role="status" aria-live="polite" className="shrink-0">
      {moved.length > 0 && (
        <section
          aria-labelledby={movedTitleId}
          data-testid="proxy-elsewhere-banner"
          className="mx-3 mt-2.5 rounded-lg border border-warning/30 bg-warning/10 px-3 py-2"
        >
          <h2
            id={movedTitleId}
            className="flex items-center gap-2 text-sm font-medium text-foreground"
          >
            <LuMapPinned
              aria-hidden="true"
              className="size-4 shrink-0 text-warning"
            />
            {t("proxyOutage.movedTitle")}
          </h2>
          <ul className="mt-1.5 max-h-36 space-y-1 overflow-y-auto">
            {moved.map((row) =>
              row.elsewhere ? (
                <ElsewhereItem
                  key={row.profileId}
                  row={row}
                  elsewhere={row.elsewhere}
                  onOpen={onOpen}
                  onRestart={onRestart}
                />
              ) : null,
            )}
          </ul>
        </section>
      )}
      {outages.length > 0 && (
        <section
          aria-labelledby={titleId}
          data-testid="proxy-outage-banner"
          className="mx-3 mt-2.5 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2"
        >
          <h2
            id={titleId}
            className="flex items-center gap-2 text-sm font-medium text-destructive-text"
          >
            <LuUnplug aria-hidden="true" className="size-4 shrink-0" />
            {t("proxyOutage.bannerTitle", { count: outages.length })}
          </h2>
          <ul className="mt-1.5 max-h-36 space-y-1 overflow-y-auto">
            {outages.map((row) => (
              <OutageItem
                key={row.profileId}
                row={row}
                onOpen={onOpen}
                onStop={onStop}
              />
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}
