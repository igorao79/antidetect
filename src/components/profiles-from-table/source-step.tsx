import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import {
  LuCircleAlert,
  LuDownload,
  LuFileSpreadsheet,
  LuFolderOpen,
  LuLoaderCircle,
  LuX,
} from "react-icons/lu";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { translateBackendError } from "@/lib/backend-errors";
import { csvDelimiter, exampleCsv } from "@/lib/profile-table/example";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import { playUiSound } from "@/lib/ui-sounds";
import { cn } from "@/lib/utils";
import { useFileDrop } from "./use-file-drop";
import type { TableSourceState } from "./use-table-source";

/** A text area takes seconds to lay out more than this, cookies mostly. */
const LARGE_PASTE_CHARS = 200_000;

/** Writes the example with this language's column names where the person says. */
function useSaveExample() {
  const { t, i18n } = useTranslation();
  return async () => {
    try {
      const path = await save({
        defaultPath: t("profileTable.fromTable.source.exampleFile"),
        filters: [{ name: "CSV", extensions: ["csv"] }],
      });
      if (!path) return;
      const english = i18n.getFixedT("en");
      const content = exampleCsv({
        label: (field) => t(`profileTable.fromTable.fields.${field}`),
        englishLabel: (field) =>
          english(`profileTable.fromTable.fields.${field}`),
        profileName: (n) => t("createProfile.defaultName", { n }),
        delimiter: csvDelimiter(),
      });
      await invoke("write_profiles_csv", { path, content });
      showSuccessToast(t("profileTable.fromTable.source.exampleSaved"));
    } catch (error) {
      showErrorToast(t("profileTable.fromTable.source.saveFailed"), {
        description: translateBackendError(t, error),
      });
    }
  };
}

function OpenedTable({ from, onClear }: { from: string; onClear: () => void }) {
  const { t } = useTranslation();
  return (
    <div
      data-slot="table-opened"
      className="flex items-center gap-2 rounded-lg bg-primary/10 py-1.5 pr-1.5 pl-3 text-sm"
    >
      <LuFileSpreadsheet
        className="size-4 shrink-0 text-primary-text"
        aria-hidden="true"
      />
      <span className="min-w-0 flex-1 truncate">{from}</span>
      <Button
        variant="subtle"
        size="icon"
        className="size-7"
        aria-label={t("common.buttons.clear")}
        onClick={onClear}
      >
        <LuX aria-hidden="true" />
      </Button>
    </div>
  );
}

export function SourceStep({ source }: { source: TableSourceState }) {
  const { t } = useTranslation();
  const textId = useId();
  const errorId = useId();
  const saveExample = useSaveExample();
  const dragging = useFileDrop(true, (path) => {
    playUiSound("drop");
    void source.openPath(path);
  });

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div
        className={cn(
          "relative flex min-h-0 flex-1 flex-col gap-2 rounded-xl border border-dashed border-foreground/20 bg-foreground/[0.02] p-3 transition-colors",
          dragging && "border-primary/60 bg-primary/5",
        )}
      >
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="soft"
            size="sm"
            data-slot="table-open-file"
            disabled={source.reading}
            onClick={() => void source.chooseFile()}
          >
            {source.reading ? (
              <LuLoaderCircle className="animate-spin" aria-hidden="true" />
            ) : (
              <LuFolderOpen aria-hidden="true" />
            )}
            {t("profileTable.fromTable.source.openFile")}
          </Button>
          <span className="text-xs text-muted-foreground">
            {t("profileTable.fromTable.source.drop")}
          </span>
          <Button
            variant="subtle"
            size="sm"
            data-slot="table-save-example"
            className="ml-auto"
            onClick={() => void saveExample()}
          >
            <LuDownload aria-hidden="true" />
            {t("profileTable.fromTable.source.example")}
          </Button>
        </div>
        {source.openedFrom && (
          <OpenedTable
            from={source.openedFrom}
            onClear={() => source.setText("")}
          />
        )}
        <Label htmlFor={textId} className="sr-only">
          {t("profileTable.fromTable.source.label")}
        </Label>
        <Textarea
          id={textId}
          data-slot="table-text"
          autoFocus
          spellCheck={false}
          wrap="off"
          value={source.text}
          aria-invalid={source.error !== null}
          aria-describedby={source.error ? errorId : undefined}
          placeholder={t("profileTable.fromTable.source.placeholder")}
          className="min-h-24 flex-1 resize-none border-0 bg-transparent px-1 font-mono text-xs shadow-none placeholder:font-sans hover:bg-transparent focus-visible:bg-transparent focus-visible:ring-0 focus-visible:ring-offset-0 aria-invalid:bg-transparent"
          onChange={(event) => source.setText(event.target.value)}
          onPaste={(event) => {
            const text = event.clipboardData.getData("text/plain");
            if (text.length < LARGE_PASTE_CHARS) return;
            event.preventDefault();
            void source.openPasted(text);
          }}
          onKeyDown={(event) => {
            if (event.key !== "Enter" || !(event.metaKey || event.ctrlKey)) {
              return;
            }
            event.preventDefault();
            if (source.canProceed) void source.proceed();
          }}
        />
        {dragging && (
          <div className="pointer-events-none absolute inset-0 grid place-items-center rounded-xl bg-background/85 ring-2 ring-primary/50">
            <p className="text-sm font-medium">
              {t("profileTable.fromTable.source.dropNow")}
            </p>
          </div>
        )}
      </div>
      {source.error && (
        <p
          id={errorId}
          role="alert"
          className="flex items-start gap-2 text-sm text-destructive-text"
        >
          <LuCircleAlert
            className="mt-0.5 size-4 shrink-0"
            aria-hidden="true"
          />
          {source.error}
        </p>
      )}
      <p className="text-xs text-muted-foreground">
        {t("profileTable.fromTable.source.formats")}
      </p>
    </div>
  );
}
