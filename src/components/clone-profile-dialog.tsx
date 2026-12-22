import { invoke } from "@tauri-apps/api/core";
import * as React from "react";
import { useTranslation } from "react-i18next";
import {
  createJobId,
  makeProfileInToast,
} from "@/components/profile-create-jobs";
import {
  ChoiceCard,
  ChoiceGroup,
} from "@/components/settings/settings-primitives";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { translateBackendError } from "@/lib/backend-errors";
import { showErrorToast, showSuccessToast, showToast } from "@/lib/toast-utils";
import type { BrowserProfile } from "@/types";
import { type CountHintLine, CountStepper } from "./create-profile-dialog";
import { RippleButton } from "./ui/ripple";

/** The most copies one clone makes; the backend refuses more. */
const MAX_COPIES = 50;

/** A profile of its own, or the same one twice, which sites can tell. */
const KINDS = ["newDevice", "exactCopy"] as const;
type Kind = (typeof KINDS)[number];

interface CloneProfileDialogProps {
  isOpen: boolean;
  onClose: () => void;
  profile: BrowserProfile | null;
  onCloneComplete?: () => void;
}

export function CloneProfileDialog({
  isOpen,
  onClose,
  profile,
  onCloneComplete,
}: CloneProfileDialogProps) {
  const { t } = useTranslation();
  const [name, setName] = React.useState("");
  const [count, setCount] = React.useState(1);
  const [kind, setKind] = React.useState<Kind>("newDevice");
  const inputRef = React.useRef<HTMLInputElement>(null);

  React.useEffect(() => {
    if (!(isOpen && profile)) return;
    // The backend numbers a copy whose name is taken ("Work 2"), so the
    // source's own name is the default (fork).
    setName(profile.name);
    setCount(1);
    setKind("newDevice");
    const handle = window.setTimeout(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    }, 0);
    return () => {
      window.clearTimeout(handle);
    };
  }, [isOpen, profile]);

  if (!profile) return null;

  // Copies are made after the dialog closes. One copy is upstream's job: a
  // slow one shows a toast with Stop. Several (fork) report in one toast.
  // Either way they come from clone_profile_copies.
  const handleClone = () => {
    const copyName = name.trim();
    if (!copyName) return;
    onClose();
    const job = {
      id: createJobId(),
      title: t("create.job.title", { name: copyName }),
      stopped: false,
    };
    const fail = (err: unknown) => {
      showErrorToast(
        t("errors.cloneProfileFailed", {
          error: translateBackendError(t, err),
        }),
        { id: job.id },
      );
    };
    const cloneCopies = (copies: number) =>
      invoke<BrowserProfile[]>("clone_profile_copies", {
        profileId: profile.id,
        name: copyName,
        count: copies,
        newDevice: kind === "newDevice",
      });
    if (count === 1) {
      makeProfileInToast(job, () => cloneCopies(1).then((made) => made[0]))
        .then(() => onCloneComplete?.())
        .catch(fail);
      return;
    }
    showToast({
      id: job.id,
      type: "loading",
      title: job.title,
      description: t("create.job.working"),
      duration: Number.POSITIVE_INFINITY,
      dismissible: false,
    });
    cloneCopies(count)
      .then((made) => {
        showSuccessToast(
          t("profileInfo.clone.madeMany", { count: made.length }),
          { id: job.id },
        );
        onCloneComplete?.();
      })
      .catch(fail);
  };

  const base = name.trim() || profile.name;
  const countHint: CountHintLine[] = [];
  if (count > 1) {
    countHint.push({
      text: t("profileInfo.clone.namesHint", {
        first: `${base} 2`,
        second: `${base} 3`,
      }),
    });
  }
  countHint.push({
    text: t("profileInfo.clone.maxHint", { max: MAX_COPIES }),
    limit: true,
    atLimitOnly: true,
  });

  return (
    <Dialog
      open={isOpen}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("profileInfo.clone.title")}</DialogTitle>
          <DialogDescription>
            {t("profileInfo.clone.description")}
          </DialogDescription>
        </DialogHeader>
        <Input
          ref={inputRef}
          value={name}
          onChange={(e) => {
            setName(e.target.value);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") handleClone();
          }}
          placeholder={t("profileInfo.clone.namePlaceholder")}
        />
        <ChoiceGroup
          value={kind}
          onValueChange={(next) => {
            setKind(next as Kind);
          }}
          label={t("profileInfo.clone.kindLabel")}
          className="grid gap-2"
          slot="clone-kind"
        >
          {KINDS.map((option) => (
            <ChoiceCard
              key={option}
              value={option}
              className="border border-foreground/10 p-3"
            >
              <span className="block text-sm font-medium">
                {t(`profileInfo.clone.${option}`)}
              </span>
              <span className="mt-0.5 block text-xs text-muted-foreground">
                {t(`profileInfo.clone.${option}Hint`)}
              </span>
            </ChoiceCard>
          ))}
        </ChoiceGroup>
        <DialogFooter>
          <RippleButton variant="outline" onClick={onClose}>
            {t("common.buttons.cancel")}
          </RippleButton>
          <CountStepper
            value={count}
            max={MAX_COPIES}
            onChange={setCount}
            hint={countHint}
            onEnter={handleClone}
          />
          <RippleButton onClick={handleClone} disabled={!name.trim()}>
            {count > 1
              ? t("profileInfo.clone.buttonMany", { count })
              : t("profileInfo.clone.button")}
          </RippleButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
