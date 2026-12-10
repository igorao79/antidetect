import { useSite } from "../context";

/**
 * "Coming soon on the App Store": an App Store-like shape that is not a link
 * and carries no Apple artwork. A disabled button, so it is announced as
 * unavailable and cannot be activated.
 */
export function StoreBadge({ compact = false }: { compact?: boolean }) {
  const { t } = useSite();

  return (
    <button
      type="button"
      disabled
      aria-disabled="true"
      aria-label={t.soon.badgeLabel}
      className={compact ? "store-badge is-compact" : "store-badge"}
    >
      <span className="store-badge-dot" aria-hidden="true" />
      {compact ? (
        <span className="store-badge-line">{t.soon.short}</span>
      ) : (
        <span className="store-badge-text">
          <span className="store-badge-kicker">{t.soon.badgeKicker}</span>
          <span className="store-badge-store">{t.soon.badgeStore}</span>
        </span>
      )}
    </button>
  );
}
