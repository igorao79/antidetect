import { useId, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuCheck, LuChevronsUpDown, LuPlus } from "react-icons/lu";
import { GenerateProxyCommandItem } from "@/components/generate-proxy-command-item";
import {
  checkHighlightedProxy,
  ProxyChoiceLabel,
} from "@/components/proxy-choice-label";
import { ProxyFormDialog } from "@/components/proxy-form-dialog";
import { ProxyGeneratorDialog } from "@/components/proxy-generator-dialog";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "@/components/ui/command";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import type { TableEngine } from "@/lib/profile-table/settings";
import { orderProxyChoices } from "@/lib/proxy-choices";
import { cn } from "@/lib/utils";
import type { StoredProxy } from "@/types";

/** Picks the proxies the rows without one take in turn. */
export function ProxyPoolPicker({
  labelId,
  storedProxies,
  value,
  onChange,
  emptyLabel,
  engine,
}: {
  labelId: string;
  storedProxies: StoredProxy[];
  value: string[];
  onChange: (update: (proxyIds: string[]) => string[]) => void;
  /** What stands there while no proxy is chosen. */
  emptyLabel: string;
  engine: TableEngine;
}) {
  const { t } = useTranslation();
  const listboxId = useId();
  const valueId = useId();
  const [open, setOpen] = useState(false);
  const [isFormOpen, setIsFormOpen] = useState(false);
  const [isGeneratorOpen, setIsGeneratorOpen] = useState(false);
  const choices = useMemo(
    () =>
      orderProxyChoices(
        storedProxies.filter(
          (proxy) => !proxy.is_cloud_managed && !proxy.is_cloud_derived,
        ),
        null,
      ),
    [storedProxies],
  );
  const only =
    value.length === 1
      ? storedProxies.find((proxy) => proxy.id === value[0])
      : undefined;
  const label =
    value.length === 0
      ? emptyLabel
      : (only?.name ??
        t("profileTable.fromTable.check.poolCount", { count: value.length }));
  const add = (ids: string[]) =>
    onChange((current) => [...new Set([...current, ...ids])]);
  const toggle = (id: string) =>
    onChange((current) =>
      current.includes(id)
        ? current.filter((other) => other !== id)
        : [...current, id],
    );

  return (
    <>
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <button
            type="button"
            role="combobox"
            data-slot="table-proxy-pool"
            aria-labelledby={`${labelId} ${valueId}`}
            aria-expanded={open}
            aria-controls={listboxId}
            className={cn(
              "flex h-8 w-full min-w-0 cursor-pointer items-center justify-between gap-2 rounded-lg bg-foreground/5 px-3 text-left text-xs transition-colors hover:bg-foreground/8",
              FOCUS_RING,
            )}
          >
            <span id={valueId} className="truncate">
              {label}
            </span>
            <LuChevronsUpDown
              className="size-3.5 shrink-0 opacity-50"
              aria-hidden="true"
            />
          </button>
        </PopoverTrigger>
        <PopoverContent
          id={listboxId}
          className="w-80 p-0"
          align="end"
          sideOffset={6}
        >
          <Command onKeyDown={checkHighlightedProxy}>
            <CommandInput
              placeholder={t("profileTable.fromTable.check.poolSearch")}
            />
            <CommandList className="max-h-[min(40vh,320px)]">
              <CommandGroup forceMount>
                <CommandItem
                  forceMount
                  value="__add_proxy__"
                  onSelect={() => {
                    setOpen(false);
                    setIsFormOpen(true);
                  }}
                >
                  <LuPlus className="size-4 shrink-0" aria-hidden="true" />
                  {t("createProfile.proxy.addProxy")}
                </CommandItem>
                <GenerateProxyCommandItem
                  onSelect={() => {
                    setOpen(false);
                    setIsGeneratorOpen(true);
                  }}
                />
              </CommandGroup>
              <CommandSeparator />
              <CommandEmpty>{t("createProfile.proxy.notFound")}</CommandEmpty>
              <CommandGroup>
                {choices.map((proxy) => {
                  const isChosen = value.includes(proxy.id);
                  return (
                    <CommandItem
                      key={proxy.id}
                      aria-label={proxy.name}
                      aria-checked={isChosen}
                      value={proxy.id}
                      keywords={[proxy.name]}
                      onSelect={() => toggle(proxy.id)}
                    >
                      <LuCheck
                        className={cn(
                          "size-4 shrink-0",
                          isChosen ? "opacity-100" : "opacity-0",
                        )}
                        aria-hidden="true"
                      />
                      <ProxyChoiceLabel proxy={proxy} />
                    </CommandItem>
                  );
                })}
              </CommandGroup>
            </CommandList>
          </Command>
          <p className="border-t px-3 py-2 text-xs text-muted-foreground">
            {t("profileTable.fromTable.check.poolHint")}
          </p>
        </PopoverContent>
      </Popover>
      <ProxyFormDialog
        isOpen={isFormOpen}
        onClose={() => setIsFormOpen(false)}
        onCreated={(proxy) => add([proxy.id])}
      />
      <ProxyGeneratorDialog
        isOpen={isGeneratorOpen}
        browsers={[engine]}
        onClose={() => setIsGeneratorOpen(false)}
        onGenerated={(proxies) => add(proxies.map((proxy) => proxy.id))}
      />
    </>
  );
}
