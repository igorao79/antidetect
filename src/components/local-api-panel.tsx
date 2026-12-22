import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SegmentedControl } from "@/components/settings/settings-primitives";
import { CopyToClipboard } from "@/components/ui/copy-to-clipboard";
import { Input } from "@/components/ui/input";
import { SettingsPanel, SettingsRow } from "@/components/ui/settings-panel";
import { translateBackendError } from "@/lib/backend-errors";
import { showErrorToast } from "@/lib/toast-utils";

type Access = "open" | "token" | "off";
interface LocalApi {
  access: Access;
  token: string | null;
  port: number | null;
}

/** Who may use the Octo Browser compatible API scripts talk to. */
export function LocalApiPanel() {
  const { t } = useTranslation();
  const [api, setApi] = useState<LocalApi | null>(null);

  const update = useCallback(
    async (request: Promise<LocalApi>) => {
      try {
        setApi(await request);
      } catch (error) {
        showErrorToast(translateBackendError(t, error));
      }
    },
    [t],
  );
  useEffect(() => {
    void update(invoke<LocalApi>("get_local_api"));
  }, [update]);
  if (!api) return null;

  return (
    <SettingsPanel
      data-testid="local-api"
      className="mt-4 divide-y divide-foreground/8"
    >
      <SettingsRow
        label={t("integrations.localApi.label")}
        description={
          api.port === null
            ? t("integrations.localApi.stopped")
            : t("integrations.localApi.description", {
                address: `http://127.0.0.1:${api.port}`,
              })
        }
      >
        <SegmentedControl<Access>
          slot="local-api-access"
          label={t("integrations.localApi.label")}
          value={api.access}
          onValueChange={(access) =>
            void update(invoke<LocalApi>("set_local_api_access", { access }))
          }
          options={[
            { value: "open", label: t("integrations.localApi.open") },
            { value: "token", label: t("integrations.localApi.token") },
            { value: "off", label: t("integrations.localApi.off") },
          ]}
        />
      </SettingsRow>
      {api.token && (
        <SettingsRow
          label={t("integrations.apiTokenLabel")}
          description={t("integrations.localApi.tokenHint")}
          htmlFor="local-api-token"
        >
          <div className="relative w-full @xl:w-72">
            <Input
              id="local-api-token"
              type="password"
              variant="soft"
              value={api.token}
              readOnly
              className="h-8 pr-9 font-mono text-xs md:text-xs"
            />
            <CopyToClipboard
              text={api.token}
              variant="subtle"
              className="absolute inset-y-1 right-1 size-6 rounded-md"
              successMessage={t("integrations.tokenCopied")}
            />
          </div>
        </SettingsRow>
      )}
    </SettingsPanel>
  );
}
