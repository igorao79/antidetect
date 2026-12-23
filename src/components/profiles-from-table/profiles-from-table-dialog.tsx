import { invoke } from "@tauri-apps/api/core";
import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { LuLoaderCircle } from "react-icons/lu";
import {
  defaultCamoufoxConfig,
  groupFromFilter,
} from "@/components/create-profile-dialog";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { StepDots } from "@/components/ui/step-dots";
import { StepTransition } from "@/components/ui/step-transition";
import { startBulkCheck, useBulkCheckRunning } from "@/hooks/use-bulk-check";
import { useGroupEvents } from "@/hooks/use-group-events";
import { useProfileTemplates } from "@/hooks/use-profile-templates";
import { useProxyEvents } from "@/hooks/use-proxy-events";
import { translateBackendError } from "@/lib/backend-errors";
import { proxiesToCheck } from "@/lib/bulk-proxy-check";
import { tableRemarks, tableRows } from "@/lib/profile-table/open-table";
import {
  type RowNotCreated,
  rowsNotCreated,
  withRemarks,
} from "@/lib/profile-table/outcome";
import { saysNoProxy } from "@/lib/profile-table/proxy-protocol";
import { rowsAsText } from "@/lib/profile-table/rows";
import {
  sharedSettings,
  toTemplateSettings,
  withCurrentTemplate,
  withoutDeleted,
} from "@/lib/profile-table/settings";
import type { TableCreateResult, TableRow } from "@/lib/profile-table/types";
import { runProxyCheck } from "@/lib/proxy-check-store";
import { notifySystem } from "@/lib/system-notify";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import type { BrowserProfile, StoredProxy } from "@/types";
import { CheckStep } from "./check-step";
import { ColumnsStep } from "./columns-step";
import { EngineNotice } from "./engine-notice";
import { ResultStep, RunStep } from "./result-step";
import { SharedSettingsForm } from "./shared-settings-form";
import { SourceStep } from "./source-step";
import { useEngineReady, useOfferedEngines } from "./use-engine-ready";
import { useTableCreate } from "./use-table-create";
import { useTablePreview } from "./use-table-preview";
import { useTableSource } from "./use-table-source";

const STEPS = ["source", "columns", "check", "run", "result"] as const;
type Step = (typeof STEPS)[number];
/** The steps a person walks; the dots count these. */
const WALKED_STEPS = 3;
const NO_ROWS: TableRow[] = [];

interface StepState {
  step: Step;
  direction: 1 | -1;
}

function moveTo(current: StepState, step: Step): StepState {
  const forward = STEPS.indexOf(step) >= STEPS.indexOf(current.step);
  return { step, direction: forward ? 1 : -1 };
}

interface Outcome {
  result: TableCreateResult;
  notCreated: RowNotCreated[];
}

interface ProfilesFromTableDialogProps {
  isOpen: boolean;
  onOpen: () => void;
  onClose: () => void;
  /** The group the profile list shows; new profiles go there. */
  selectedGroupId?: string;
  /** Shows the profiles in the list, selected. */
  onSelectProfiles: (profileIds: string[]) => void;
}

/** Checks the proxies the new profiles use, in the toast of the Network page. */
async function checkProxiesOf(
  profileIds: string[],
  errorText: (error: unknown) => string,
): Promise<boolean> {
  const [profiles, proxies] = await Promise.all([
    invoke<BrowserProfile[]>("list_browser_profiles"),
    invoke<StoredProxy[]>("get_stored_proxies"),
  ]);
  const wanted = new Set(profileIds);
  const targets = proxiesToCheck(
    profiles.filter((profile) => wanted.has(profile.id)),
    proxies,
  );
  if (targets.length === 0) return false;
  void startBulkCheck("proxy", targets, async (proxy) => {
    const result = await runProxyCheck(proxy, errorText);
    return result ? result.is_valid : null;
  });
  return true;
}

/**
 * Creates many profiles from a pasted table or a file: what each column holds,
 * then every row with its problems, and only then the profiles. It stays
 * mounted once opened, so closing it keeps what was pasted and a creation
 * that is under way.
 */
export function ProfilesFromTableDialog({
  isOpen,
  onOpen,
  onClose,
  selectedGroupId,
  onSelectProfiles,
}: ProfilesFromTableDialogProps) {
  const { t } = useTranslation();
  const [{ step, direction }, goTo] = useReducer(moveTo, {
    step: "source",
    direction: 1,
  });
  const source = useTableSource(useCallback(() => goTo("columns"), []));
  const { table } = source;
  const listGroupId = groupFromFilter(selectedGroupId);
  const [shared, setShared] = useState(() => sharedSettings(listGroupId));
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const { progress, stopping, create, stop } = useTableCreate();
  const checksRunning = useBulkCheckRunning("proxy");

  const isOpenRef = useRef(isOpen);
  isOpenRef.current = isOpen;
  // A visit from another group starts there, unless a table is under way.
  useEffect(() => {
    if (isOpen && !table) {
      setShared((current) => ({ ...current, groupId: listGroupId }));
    }
  }, [isOpen, table, listGroupId]);

  const { storedProxies, isLoading: isLoadingProxies } = useProxyEvents();
  const { groups, isLoading: isLoadingGroups } = useGroupEvents();
  const templates = useProfileTemplates();
  const offered = useOfferedEngines();
  // Only when one of the lists changes: a proxy added from the picker is
  // chosen a moment before the list has it. A template is chosen from its
  // list, so the list is there by then.
  useEffect(() => {
    if (isLoadingProxies || isLoadingGroups) return;
    setShared((current) =>
      withoutDeleted(
        withCurrentTemplate(current, templates, offered),
        storedProxies,
        groups,
      ),
    );
  }, [
    templates,
    offered,
    storedProxies,
    groups,
    isLoadingProxies,
    isLoadingGroups,
  ]);

  // As one text, so that other proxies coming and going change no row.
  const noneNames = storedProxies
    .map(({ name }) => name.trim())
    .filter(saysNoProxy)
    .join("\n");
  const storedNames = useMemo(
    () => new Set(noneNames.split("\n")),
    [noneNames],
  );
  const rows = useMemo(
    () =>
      table
        ? tableRows(
            table,
            (login) => t("profileTable.fromTable.loginNote", { login }),
            storedNames,
          )
        : NO_ROWS,
    [table, t, storedNames],
  );
  const settings = useMemo(
    () => toTemplateSettings(shared, defaultCamoufoxConfig()),
    [shared],
  );
  const isChecking = isOpen && step === "check";
  const {
    preview: checked,
    checking,
    error,
  } = useTablePreview(rows, settings, isChecking);
  const preview = useMemo(
    () =>
      checked &&
      table &&
      withRemarks(checked, tableRemarks(table, storedNames)),
    [checked, table, storedNames],
  );
  const readiness = useEngineReady(shared.engine, isChecking);

  const reset = () => {
    source.setText("");
    setShared(sharedSettings(listGroupId));
    setOutcome(null);
    setFailure(null);
    goTo("source");
  };

  const close = () => {
    onClose();
    // A result with rows to correct waits for the next visit.
    if (step === "result" && !outcome?.notCreated.length) reset();
  };

  const announce = (result: TableCreateResult, failed: number) => {
    const created = t("profileTable.fromTable.result.created", {
      count: result.created.length,
    });
    const description =
      failed > 0
        ? t("profileTable.fromTable.result.notCreated", { count: failed })
        : undefined;
    showSuccessToast(created, {
      description,
      action: {
        label: t("profileTable.fromTable.run.show"),
        onClick: onOpen,
      },
    });
  };

  const start = async () => {
    if (!preview) return;
    setFailure(null);
    goTo("run");
    try {
      const result = await create({ rows, settings }, preview.creatable);
      const notCreated = rowsNotCreated(preview.rows, result);
      setOutcome({ result, notCreated });
      goTo("result");
      if (!isOpenRef.current) announce(result, notCreated.length);
      void notifySystem({
        title: t("profileTable.fromTable.run.finished"),
        body: t("profileTable.fromTable.result.created", {
          count: result.created.length,
        }),
      });
    } catch (cause) {
      const text = translateBackendError(t, cause);
      setFailure(text);
      goTo("check");
      if (!isOpenRef.current) showErrorToast(text);
    }
  };

  const createdIds = outcome?.result.created.map(({ id }) => id) ?? [];

  const checkProxies = async () => {
    try {
      const started = await checkProxiesOf(createdIds, (cause) =>
        translateBackendError(t, cause),
      );
      if (!started) showSuccessToast(t("profileTable.bulkProxyCheck.none"));
    } catch (cause) {
      showErrorToast(translateBackendError(t, cause));
    }
  };

  const failedText = () => {
    if (!table || !outcome) return "";
    return rowsAsText(
      { ...table, rows: table.sheets[table.sheet].rows },
      outcome.notCreated.map(({ row }) => row),
    );
  };

  const description = {
    source: t("profileTable.fromTable.source.description"),
    columns: t("profileTable.fromTable.columns.description"),
    check: t("profileTable.fromTable.check.description"),
    run: t("profileTable.fromTable.run.description"),
    result: null,
  }[step];
  const creatable = preview?.creatable ?? 0;
  const isCreateDisabled =
    checking || creatable === 0 || readiness.state !== "ready";
  const walked = STEPS.indexOf(step);

  return (
    <Dialog open={isOpen} onOpenChange={(open) => !open && close()}>
      <DialogContent
        data-slot="profiles-from-table"
        className="flex h-[min(44rem,calc(100vh-3rem))] max-w-5xl flex-col overflow-hidden"
      >
        <DialogHeader>
          <DialogTitle>
            {step === "run"
              ? t("profileTable.fromTable.run.title")
              : t("profileTable.fromTable.title")}
          </DialogTitle>
          <DialogDescription className={description ? undefined : "sr-only"}>
            {description ?? t("profileTable.fromTable.title")}
          </DialogDescription>
        </DialogHeader>

        <StepTransition
          transitionKey={step}
          direction={direction}
          className="flex min-h-0 flex-1 flex-col"
        >
          {step === "source" && <SourceStep source={source} />}
          {step === "columns" && table && (
            <ColumnsStep table={table} onChange={source.setTable} />
          )}
          {step === "check" && (
            <CheckStep
              rows={rows}
              sharedTags={shared.tags}
              preview={preview}
              checking={checking}
              error={failure ?? error}
            >
              <SharedSettingsForm
                settings={shared}
                offered={offered}
                templates={templates}
                groups={groups}
                storedProxies={storedProxies}
                onChange={(update) => {
                  setFailure(null);
                  setShared(update);
                }}
              />
              <EngineNotice engine={shared.engine} readiness={readiness} />
            </CheckStep>
          )}
          {step === "run" && progress && (
            <RunStep progress={progress} stopping={stopping} />
          )}
          {step === "result" && outcome && (
            <ResultStep
              result={outcome.result}
              notCreated={outcome.notCreated}
              failedText={failedText}
            />
          )}
        </StepTransition>

        <DialogFooter className="items-center">
          {walked < WALKED_STEPS && (
            <StepDots
              count={WALKED_STEPS}
              current={walked}
              label={t("profileTable.fromTable.step", {
                n: walked + 1,
                total: WALKED_STEPS,
              })}
              className="mr-auto"
            />
          )}
          {step === "source" && (
            <Button
              data-slot="table-next"
              disabled={!source.canProceed}
              onClick={() => void source.proceed()}
            >
              {source.reading && (
                <LuLoaderCircle className="animate-spin" aria-hidden="true" />
              )}
              {t("welcome.next")}
            </Button>
          )}
          {step === "columns" && (
            <>
              <Button variant="outline" onClick={() => goTo("source")}>
                {t("common.buttons.back")}
              </Button>
              <Button
                data-slot="table-next"
                disabled={rows.length === 0}
                onClick={() => goTo("check")}
              >
                {t("welcome.next")}
              </Button>
            </>
          )}
          {step === "check" && (
            <>
              <Button variant="outline" onClick={() => goTo("columns")}>
                {t("common.buttons.back")}
              </Button>
              <Button
                data-slot="table-create"
                disabled={isCreateDisabled}
                onClick={() => void start()}
              >
                {creatable > 0
                  ? t("profileTable.fromTable.check.create", {
                      count: creatable,
                    })
                  : t("profileTable.fromTable.check.createNone")}
              </Button>
            </>
          )}
          {step === "run" && (
            <Button
              variant="outline"
              data-slot="table-stop"
              disabled={stopping}
              onClick={() => {
                stop().catch((cause: unknown) => {
                  showErrorToast(translateBackendError(t, cause));
                });
              }}
            >
              {t("common.buttons.stop")}
            </Button>
          )}
          {step === "result" && (
            <>
              <Button variant="outline" className="mr-auto" onClick={reset}>
                {t("profileTable.fromTable.result.another")}
              </Button>
              {createdIds.length > 0 && (
                <>
                  <Button
                    variant="soft"
                    data-slot="table-check-proxies"
                    disabled={checksRunning}
                    onClick={() => void checkProxies()}
                  >
                    {t("profileTable.fromTable.result.checkProxies")}
                  </Button>
                  <Button
                    data-slot="table-select-created"
                    onClick={() => {
                      close();
                      onSelectProfiles(createdIds);
                    }}
                  >
                    {t("profileTable.fromTable.result.select")}
                  </Button>
                </>
              )}
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
