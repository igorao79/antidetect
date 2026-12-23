"use client";

import { useId, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuCheck, LuChevronsUpDown, LuUsers } from "react-icons/lu";
import {
  Command,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "@/components/ui/command";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { profileChoices } from "@/lib/cookie-files";
import { cn } from "@/lib/utils";
import type { BrowserProfile } from "@/types";

/** More than a person reads through; the search finds the rest. */
const SHOWN_PROFILES = 60;
const SKIP = "__skip__";
const SHOW_ALL = "__all__";

interface CookieFileProfilePickerProps {
  profiles: BrowserProfile[];
  /** The profiles the import is for, or null for all of them. */
  selected: ReadonlySet<string> | null;
  /** Profiles the file may belong to, listed first. */
  candidates: string[];
  value: string | null;
  /** The person decided to leave this file out. */
  skipped: boolean;
  disabled: boolean;
  fileName: string;
  onChange: (profileId: string | null) => void;
}

/** A searchable profile list for one file, with "skip this file" on top. */
export function CookieFileProfilePicker({
  value,
  skipped,
  profiles,
  selected,
  disabled,
  fileName,
  candidates,
  onChange,
}: CookieFileProfilePickerProps) {
  const { t } = useTranslation();
  const listId = useId();
  const [open, setOpen] = useState(false);
  const current = profiles.find((profile) => profile.id === value);
  const pick = (profileId: string | null) => {
    onChange(profileId);
    setOpen(false);
  };

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          role="combobox"
          aria-label={t("cookieFiles.profileFor", { name: fileName })}
          aria-expanded={open}
          aria-controls={listId}
          disabled={disabled}
          className="flex h-8 w-full min-w-0 items-center justify-between gap-2 rounded-md bg-foreground/5 px-2.5 text-left text-xs outline-none transition-colors hover:bg-foreground/10 focus-visible:ring-2 focus-visible:ring-primary/40 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <span className={cn("truncate", !current && "text-muted-foreground")}>
            {current?.name ??
              t(skipped ? "cookieFiles.skipped" : "cookieFiles.chooseProfile")}
          </span>
          <LuChevronsUpDown
            className="size-3.5 shrink-0 opacity-50"
            aria-hidden="true"
          />
        </button>
      </PopoverTrigger>
      <PopoverContent
        id={listId}
        className="w-(--radix-popover-trigger-width) min-w-72 p-0"
        align="start"
        sideOffset={6}
      >
        <ProfileList
          profiles={profiles}
          selected={selected}
          candidates={candidates}
          value={value}
          skipped={skipped}
          onPick={pick}
        />
      </PopoverContent>
    </Popover>
  );
}

function ProfileList({
  profiles,
  selected,
  candidates,
  value,
  skipped,
  onPick,
}: {
  profiles: BrowserProfile[];
  selected: ReadonlySet<string> | null;
  candidates: string[];
  value: string | null;
  skipped: boolean;
  onPick: (profileId: string | null) => void;
}) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [showAll, setShowAll] = useState(selected === null);
  const { shown, hidden } = useMemo(() => {
    const likely = value === null ? candidates : [value, ...candidates];
    const offered =
      showAll || selected === null
        ? profiles
        : profiles.filter(({ id }) => id === value || selected.has(id));
    return profileChoices(offered, likely, query, SHOWN_PROFILES);
  }, [profiles, selected, showAll, candidates, value, query]);

  // Enter takes the profile in front, never "skip" by accident.
  const [front] = useState(shown[0]?.id ?? SKIP);

  return (
    <Command shouldFilter={false} defaultValue={front}>
      <CommandInput
        value={query}
        onValueChange={setQuery}
        placeholder={t("cookieFiles.searchProfiles")}
      />
      <CommandList>
        {query === "" && (
          <>
            <CommandGroup>
              <CommandItem value={SKIP} onSelect={() => onPick(null)}>
                <Chosen when={skipped} />
                {t("cookieFiles.skip")}
              </CommandItem>
            </CommandGroup>
            <CommandSeparator />
          </>
        )}
        {shown.length === 0 && (
          <p className="py-6 text-center text-sm text-muted-foreground">
            {t(
              showAll
                ? "cookieFiles.noProfiles"
                : "cookieFiles.noSelectedProfiles",
            )}
          </p>
        )}
        <CommandGroup
          heading={showAll ? undefined : t("cookieFiles.selectedProfiles")}
        >
          {shown.map((profile) => (
            <CommandItem
              key={profile.id}
              value={profile.id}
              aria-label={profile.name}
              onSelect={() => onPick(profile.id)}
            >
              <Chosen when={profile.id === value} />
              <span className="truncate">{profile.name}</span>
            </CommandItem>
          ))}
        </CommandGroup>
        {hidden > 0 && (
          <p className="px-3 pb-2 text-xs text-muted-foreground">
            {t("cookieFiles.moreProfiles", { count: hidden })}
          </p>
        )}
        {!showAll && (
          <>
            <CommandSeparator />
            <CommandGroup>
              <CommandItem value={SHOW_ALL} onSelect={() => setShowAll(true)}>
                <LuUsers aria-hidden="true" className="size-4 shrink-0" />
                {t("cookieFiles.showAllProfiles")}
              </CommandItem>
            </CommandGroup>
          </>
        )}
      </CommandList>
    </Command>
  );
}

function Chosen({ when }: { when: boolean }) {
  return (
    <LuCheck
      className={cn("size-4 shrink-0", when ? "opacity-100" : "opacity-0")}
      aria-hidden="true"
    />
  );
}
