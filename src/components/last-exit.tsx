"use client";

import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { LuMapPinned } from "react-icons/lu";
import { FlagIcon } from "@/components/flag-icon";
import { Button } from "@/components/ui/button";
import { CopyToClipboard } from "@/components/ui/copy-to-clipboard";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip";
import { countryName } from "@/lib/country-name";
import {
  type CountryChange,
  countryChange,
  exitMoment,
  isCurrentExit,
  type LastExit,
  type ProfileExits,
} from "@/lib/last-exit";
import { dismissExitChange, useLastExits } from "@/lib/last-exit-store";
import { cn } from "@/lib/utils";
import type { BrowserProfile } from "@/types";

/** "Germany, 203.0.113.7, yesterday at 14:20", in its parts. */
function exitWords(t: TFunction, language: string, exit: LastExit) {
  return {
    place: exit.country
      ? countryName(language, exit.country)
      : t("lastExit.unknownPlace"),
    ip: exit.ip,
    moment: t(
      "lastExit.moment",
      exitMoment(exit.at, Math.floor(Date.now() / 1000), language),
    ),
  };
}

function changeText(t: TFunction, language: string, change: CountryChange) {
  return t("lastExit.changed", {
    from: countryName(language, change.from),
    to: countryName(language, change.to),
  });
}

/** Flag and country code of a profile's last exit; the address is a hover away. */
export function LastExitCell({
  profile,
  exits: { last },
  running,
}: {
  profile: BrowserProfile;
  exits: ProfileExits;
  running: boolean;
}) {
  const { t, i18n } = useTranslation();
  const words = exitWords(t, i18n.language, last);
  return (
    <div
      data-slot="profile-last-exit-cell"
      className="flex h-7 w-full items-center gap-1"
    >
      <Tooltip>
        <TooltipTrigger asChild>
          <span className="flex min-w-0 flex-1 items-center gap-1.5 text-xs text-muted-foreground">
            {last.country && <FlagIcon countryCode={last.country} />}
            <span className="truncate">{last.country ?? "?"}</span>
          </span>
        </TooltipTrigger>
        <TooltipContent>
          {isCurrentExit(last, running, profile.last_launch)
            ? t("lastExit.now", words)
            : t("lastExit.last", words)}
        </TooltipContent>
      </Tooltip>
      <CopyToClipboard
        text={last.ip}
        variant="subtle"
        className="row-reveal size-6 rounded-md"
        aria-label={t("lastExit.copyIp")}
        successMessage={t("lastExit.ipCopied")}
      />
    </div>
  );
}

/** A row whose profile came out in another country; a click clears it. */
export function ExitChangeMark({
  profileId,
  exits,
}: {
  profileId: string;
  exits: ProfileExits | undefined;
}) {
  const { t, i18n } = useTranslation();
  const change = countryChange(exits);
  if (!change) return null;
  const text = changeText(t, i18n.language, change);
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          data-slot="profile-exit-change"
          aria-label={`${text}. ${t("lastExit.clickToHide")}`}
          className={cn(
            "grid size-5 shrink-0 cursor-pointer place-items-center rounded-md text-muted-foreground hover:bg-foreground/8",
            FOCUS_RING,
          )}
          onClick={() => dismissExitChange(profileId)}
        >
          <LuMapPinned className="size-3.5" aria-hidden="true" />
        </button>
      </TooltipTrigger>
      <TooltipContent className="max-w-64">
        <span className="block">{text}</span>
        <span className="block opacity-80">{t("lastExit.clickToHide")}</span>
      </TooltipContent>
    </Tooltip>
  );
}

/** The last exit and the one before it, in a profile's network section. */
export function ProfileLastExit({
  profile,
  running,
}: {
  profile: BrowserProfile;
  running: boolean;
}) {
  const { t, i18n } = useTranslation();
  const exits = useLastExits()[profile.id];
  if (!exits) return null;
  const { last, previous } = exits;
  const current = isCurrentExit(last, running, profile.last_launch);
  const lastWords = exitWords(t, i18n.language, last);
  const previousWords = previous && exitWords(t, i18n.language, previous);
  const change = countryChange(exits);
  return (
    <div
      data-slot="profile-last-exit"
      className="flex flex-col gap-1 rounded-lg bg-foreground/5 px-3 py-2.5 text-xs"
    >
      <div className="flex min-h-6 items-center gap-1.5">
        {last.country && <FlagIcon countryCode={last.country} />}
        <span className="min-w-0 select-text">
          {current
            ? t("lastExit.now", lastWords)
            : t("lastExit.last", lastWords)}
        </span>
        <CopyToClipboard
          text={last.ip}
          variant="subtle"
          className="ml-auto size-6 shrink-0 rounded-md"
          aria-label={t("lastExit.copyIp")}
          successMessage={t("lastExit.ipCopied")}
        />
      </div>
      {previousWords && (
        <p className="text-muted-foreground select-text">
          {current
            ? t("lastExit.last", previousWords)
            : t("lastExit.before", previousWords)}
        </p>
      )}
      {change && (
        <div
          data-slot="profile-last-exit-change"
          className="flex items-center gap-1.5"
        >
          <LuMapPinned
            className="size-3.5 shrink-0 text-muted-foreground"
            aria-hidden="true"
          />
          <span className="min-w-0">
            {changeText(t, i18n.language, change)}
          </span>
          <Button
            type="button"
            variant="soft"
            size="sm"
            className="ml-auto h-7 shrink-0 px-2 text-xs"
            onClick={() => dismissExitChange(profile.id)}
          >
            {t("lastExit.hide")}
          </Button>
        </div>
      )}
    </div>
  );
}
